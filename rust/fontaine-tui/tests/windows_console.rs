#![cfg(windows)]

use std::ffi::c_void;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use fontaine_testkit::example_bin;
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
    STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

const VT_INPUT: u32 = 0x0200;
const TEST_TIMEOUT: Duration = Duration::from_secs(12);

#[test]
fn a_claimed_console_decodes_keys_and_a_dirty_console_exposes_the_regression() {
    let probe = example_bin("fontaine-tui", "console_probe");
    let dir = tempfile::tempdir().expect("temporary report directory");
    let claimed_report = dir.path().join("claimed.txt");
    let claimed = run_probe(
        &probe,
        &claimed_report,
        &["--vt-input", "--claim", "--count", "4"],
        true,
        true,
        TEST_TIMEOUT,
    )
    .unwrap_or_else(|report| panic!("claimed-console probe failed; report:\n{report}"));
    assert_mode(&claimed, "mode=", true);
    assert_mode(&claimed, "claimed=", false);
    let presses = press_lines(&claimed);
    assert_eq!(
        presses,
        [
            "key press Up -",
            "key press Char(x) -",
            "key press Enter -",
            "key press Char(c) CONTROL",
        ],
        "unexpected claimed-mode key report:\n{claimed}"
    );
    assert!(claimed.lines().any(|line| line == "done count keys=4"));

    let broken_report = dir.path().join("dirty.txt");
    let broken = run_probe(
        &probe,
        &broken_report,
        &["--vt-input", "--deadline", "2000", "--await-input"],
        true,
        false,
        Duration::from_secs(8),
    )
    .unwrap_or_else(|report| panic!("dirty-console probe failed; report:\n{report}"));
    assert_mode(&broken, "mode=", true);
    assert!(!broken.lines().any(|line| line.starts_with("claimed=")));
    assert_eq!(
        press_lines(&broken),
        [
            "key press Char([) -",
            "key press Char(A) -",
            "key press Char(x) -"
        ],
        "unexpected dirty-mode key report:\n{broken}"
    );
    assert!(
        !broken.lines().any(|line| {
            line == "key press Up -"
                || line == "key press Enter -"
                || line.contains("key press ") && line.contains("CONTROL")
        }),
        "dirty console unexpectedly decoded control keys:\n{broken}"
    );
    assert!(broken.lines().any(|line| line == "done deadline keys=3"));
}

fn assert_mode(report: &str, prefix: &str, vt_input: bool) {
    let line = report
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("missing {prefix} line in report:\n{report}"));
    let mode = u32::from_str_radix(line.trim_start_matches(prefix), 16)
        .unwrap_or_else(|error| panic!("invalid mode line {line:?}: {error}"));
    assert_eq!(mode & VT_INPUT != 0, vt_input, "{line}");
}

fn press_lines(report: &str) -> Vec<&str> {
    report
        .lines()
        .filter(|line| line.starts_with("key press "))
        .collect()
}

fn run_probe(
    probe: &Path,
    report_path: &Path,
    args: &[&str],
    add_vt_input: bool,
    wait_for_claim: bool,
    timeout: Duration,
) -> Result<String, String> {
    let mut harness = ConsoleHarness::start(probe, report_path, args);
    let result = (|| {
        let expected = if wait_for_claim {
            &["mode=", "claimed="][..]
        } else {
            &["mode="][..]
        };
        let until = Instant::now() + timeout;
        wait_for_lines(report_path, expected, until)?;
        if add_vt_input {
            harness.write_input(b"\x1b[Ax\r\x03")?;
        }
        let report = wait_for_lines(report_path, &["done "], until)?;
        let remaining = until.saturating_duration_since(Instant::now());
        let process = harness
            .process
            .expect("process handle remains open until cleanup");
        // SAFETY: the process handle is live until cleanup and the wait is deadline-bounded.
        let wait = unsafe {
            WaitForSingleObject(process, remaining.as_millis().min(u32::MAX as u128) as u32)
        };
        if remaining.is_zero() || wait != WAIT_OBJECT_0 {
            return Err(format!(
                "child process did not exit before the test deadline\n{report}"
            ));
        }
        harness.exited = true;
        Ok(read_report(report_path))
    })();
    harness.cleanup();
    result.map_err(|error| {
        let output = harness
            .output
            .lock()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_else(|_| "<pseudoconsole output lock poisoned>".into());
        format!(
            "{error}\nfinal report:\n{}\npseudoconsole output:\n{output}",
            read_report(report_path)
        )
    })
}

fn wait_for_lines(path: &Path, prefixes: &[&str], until: Instant) -> Result<String, String> {
    loop {
        let report = read_report(path);
        if prefixes
            .iter()
            .all(|prefix| report.lines().any(|line| line.starts_with(prefix)))
        {
            return Ok(report);
        }
        if Instant::now() >= until {
            return Err(format!("timed out waiting for {prefixes:?}\n{report}"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn read_report(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

// Stored as a usize so a pipe handle can move into its reader thread.
struct OwnedHandle(Option<usize>);

impl OwnedHandle {
    fn new(handle: HANDLE) -> Self {
        Self(Some(handle as usize))
    }

    fn raw(&self) -> HANDLE {
        self.0.expect("handle remains open until taken or dropped") as HANDLE
    }

    fn take(&mut self) -> HANDLE {
        self.0.take().expect("handle is taken at most once") as HANDLE
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: this guard is the sole owner of the handle.
            unsafe {
                CloseHandle(handle as HANDLE);
            }
        }
    }
}

struct OwnedPseudoConsole(Option<HPCON>);

impl OwnedPseudoConsole {
    fn take(&mut self) -> HPCON {
        self.0.take().expect("pseudoconsole is taken at most once")
    }
}

impl Drop for OwnedPseudoConsole {
    fn drop(&mut self) {
        if let Some(pseudo) = self.0.take() {
            // SAFETY: this guard is the sole owner of the pseudoconsole.
            unsafe {
                ClosePseudoConsole(pseudo);
            }
        }
    }
}

struct OwnedAttributeList(*mut c_void);

impl Drop for OwnedAttributeList {
    fn drop(&mut self) {
        // SAFETY: this guard owns the initialized attribute list.
        unsafe {
            DeleteProcThreadAttributeList(self.0);
        }
    }
}

fn create_pipe(security: &SECURITY_ATTRIBUTES) -> (OwnedHandle, OwnedHandle) {
    let mut read = ptr::null_mut();
    let mut write = ptr::null_mut();
    // SAFETY: both pointers are writable and security is a valid SECURITY_ATTRIBUTES.
    assert_ne!(unsafe { CreatePipe(&mut read, &mut write, security, 0) }, 0);
    (OwnedHandle::new(read), OwnedHandle::new(write))
}

struct ConsoleHarness {
    pseudo: Option<HPCON>,
    input_read: Option<HANDLE>,
    input_write: Option<HANDLE>,
    output_write: Option<HANDLE>,
    process: Option<HANDLE>,
    output_reader: Option<JoinHandle<()>>,
    output: Arc<Mutex<Vec<u8>>>,
    exited: bool,
}

impl ConsoleHarness {
    fn start(probe: &Path, report: &Path, args: &[&str]) -> ConsoleHarness {
        // SAFETY: this test owns each newly created pipe, pseudo-console, attribute list and child handle.
        unsafe {
            let security = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: ptr::null_mut(),
                bInheritHandle: 1,
            };
            let (mut input_read, mut input_write) = create_pipe(&security);
            let (output_read, mut output_write) = create_pipe(&security);

            assert_ne!(
                SetHandleInformation(input_write.raw(), HANDLE_FLAG_INHERIT, 0),
                0
            );
            assert_ne!(
                SetHandleInformation(output_read.raw(), HANDLE_FLAG_INHERIT, 0),
                0
            );

            let mut pseudo = OwnedPseudoConsole(None);
            let mut pseudo_handle = 0;
            let result = CreatePseudoConsole(
                COORD { X: 80, Y: 24 },
                input_read.raw(),
                output_write.raw(),
                0,
                &mut pseudo_handle,
            );
            assert!(
                result >= 0,
                "CreatePseudoConsole failed: HRESULT {result:#x}"
            );
            pseudo.0 = Some(pseudo_handle);
            let mut attribute_bytes = 0;
            let _ = InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attribute_bytes);
            assert!(attribute_bytes > 0, "attribute-list size was not returned");
            let mut attributes =
                vec![0usize; attribute_bytes.div_ceil(std::mem::size_of::<usize>())];
            let list = attributes.as_mut_ptr().cast();
            assert_ne!(
                InitializeProcThreadAttributeList(list, 1, 0, &mut attribute_bytes),
                0,
                "InitializeProcThreadAttributeList failed"
            );
            let _attributes = OwnedAttributeList(list);
            assert_ne!(
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                    pseudo_handle as *const c_void,
                    std::mem::size_of::<HPCON>(),
                    ptr::null_mut(),
                    ptr::null(),
                ),
                0,
                "UpdateProcThreadAttribute failed"
            );

            let mut command = vec![quote_arg(&probe.to_string_lossy())];
            command.extend(args.iter().map(|arg| quote_arg(arg)));
            command.push("--report".into());
            command.push(quote_arg(&report.to_string_lossy()));
            let mut command: Vec<u16> = command.join(" ").encode_utf16().chain([0]).collect();
            let application: Vec<u16> = probe.as_os_str().encode_wide().chain([0]).collect();
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = list;
            let mut info = PROCESS_INFORMATION::default();
            let created = CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT,
                ptr::null(),
                ptr::null(),
                &startup.StartupInfo,
                &mut info,
            );
            assert_ne!(
                created,
                0,
                "CreateProcessW failed: {}",
                std::io::Error::last_os_error()
            );
            let mut process = OwnedHandle::new(info.hProcess);
            drop(OwnedHandle::new(info.hThread));

            let captured = Arc::new(Mutex::new(Vec::new()));
            let output_capture = captured.clone();
            let output_reader = thread::spawn(move || {
                let handle = output_read.raw();
                let mut buffer = [0u8; 4096];
                loop {
                    let mut read = 0;
                    // SAFETY: this thread owns the pipe read handle and passes a writable buffer.
                    if ReadFile(
                        handle,
                        buffer.as_mut_ptr(),
                        buffer.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    ) == 0
                        || read == 0
                    {
                        break;
                    }
                    if let Ok(mut captured) = output_capture.lock() {
                        captured.extend_from_slice(&buffer[..read as usize]);
                    }
                }
            });
            ConsoleHarness {
                pseudo: Some(pseudo.take()),
                input_read: Some(input_read.take()),
                input_write: Some(input_write.take()),
                output_write: Some(output_write.take()),
                process: Some(process.take()),
                output_reader: Some(output_reader),
                output: captured,
                exited: false,
            }
        }
    }

    fn write_input(&mut self, bytes: &[u8]) -> Result<(), String> {
        let handle = self
            .input_write
            .expect("input pipe remains open until cleanup");
        let mut written = 0;
        // SAFETY: handle is the live parent-side pipe writer and bytes is readable for its length.
        let ok = unsafe {
            WriteFile(
                handle,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 || written as usize != bytes.len() {
            return Err(format!(
                "could not write pseudoconsole input: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn cleanup(&mut self) {
        // SAFETY: this harness owns all handles until each close and waits only on its child.
        unsafe {
            if let Some(input) = self.input_write.take() {
                CloseHandle(input);
            }
            if let Some(pseudo) = self.pseudo.take() {
                ClosePseudoConsole(pseudo);
            }
            if let Some(handle) = self.input_read.take() {
                CloseHandle(handle);
            }
            if let Some(handle) = self.output_write.take() {
                CloseHandle(handle);
            }
            if let Some(process) = self.process.take() {
                if !self.exited && WaitForSingleObject(process, 0) != WAIT_OBJECT_0 {
                    let _ = TerminateProcess(process, 1);
                    let _ = WaitForSingleObject(process, 2_000);
                }
                let _ = CloseHandle(process);
            }
        }
        if let Some(reader) = self.output_reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for ConsoleHarness {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn quote_arg(arg: &str) -> String {
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(slashes * 2 + 1));
                quoted.push('"');
                slashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(slashes));
                slashes = 0;
                quoted.push(ch);
            }
        }
    }
    quoted.push_str(&"\\".repeat(slashes * 2));
    quoted.push('"');
    quoted
}
