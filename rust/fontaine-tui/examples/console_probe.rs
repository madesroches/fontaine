use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut vt_input = false;
    let mut claim = false;
    let mut count = None;
    let mut deadline = None;
    let mut report = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--vt-input" => vt_input = true,
            "--claim" => claim = true,
            "--count" => {
                count = Some(
                    args.next()
                        .ok_or("--count needs a value")?
                        .parse::<usize>()?,
                )
            }
            "--deadline" => {
                deadline = Some(Duration::from_millis(
                    args.next()
                        .ok_or("--deadline needs a value")?
                        .parse::<u64>()?,
                ));
            }
            "--report" => report = Some(PathBuf::from(args.next().ok_or("--report needs a path")?)),
            _ => return Err(format!("unknown argument: {arg}").into()),
        }
    }
    let report = report.ok_or("--report is required")?;
    let mut out = BufWriter::new(File::create(report)?);
    #[cfg(windows)]
    run_windows(&mut out, vt_input, claim, count, deadline)?;
    #[cfg(not(windows))]
    {
        let _ = (vt_input, claim, count, deadline);
        writeln!(out, "unsupported")?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(windows)]
fn run_windows(
    out: &mut impl Write,
    vt_input: bool,
    claim: bool,
    count: Option<usize>,
    deadline: Option<Duration>,
) -> Result<(), Box<dyn Error>> {
    use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
    use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode, SetConsoleMode,
    };

    enable_raw_mode()?;
    let console_input: Vec<u16> = "CONIN$\0".encode_utf16().collect();
    // SAFETY: the terminated UTF-16 device path is valid and all optional pointers are null.
    let stdin = unsafe {
        CreateFileW(
            console_input.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if stdin.is_null() || stdin == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().into());
    }
    if vt_input {
        let mut mode = 0;
        // SAFETY: stdin is the valid console input handle and mode is writable.
        if unsafe { GetConsoleMode(stdin, &mut mode) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: stdin is a valid console input handle and mode is a bit mask.
        if unsafe { SetConsoleMode(stdin, mode | ENABLE_VIRTUAL_TERMINAL_INPUT) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let mut mode = 0;
    // SAFETY: stdin is the valid console input handle and mode is writable.
    if unsafe { GetConsoleMode(stdin, &mut mode) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    writeln!(out, "mode={mode:08x}")?;
    out.flush()?;
    if claim {
        fontaine_tui::console::claim_input();
        // SAFETY: stdin is the valid console input handle and mode is writable.
        if unsafe { GetConsoleMode(stdin, &mut mode) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        writeln!(out, "claimed={mode:08x}")?;
        out.flush()?;
    }

    let duration = deadline.unwrap_or(Duration::from_secs(10));
    let until = Instant::now() + duration;
    let mut presses = 0;
    loop {
        if count.is_some_and(|limit| presses >= limit) {
            writeln!(out, "done count keys={presses}")?;
            out.flush()?;
            break;
        }
        let now = Instant::now();
        if now >= until {
            writeln!(out, "done deadline keys={presses}")?;
            out.flush()?;
            break;
        }
        if !event::poll((until - now).min(Duration::from_millis(100)))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            let kind = match key.kind {
                KeyEventKind::Press => {
                    presses += 1;
                    "press"
                }
                KeyEventKind::Repeat => "repeat",
                KeyEventKind::Release => "release",
            };
            let code = match key.code {
                KeyCode::Char(c) => format!("Char({c})"),
                KeyCode::Up => "Up".to_string(),
                KeyCode::Down => "Down".to_string(),
                KeyCode::Left => "Left".to_string(),
                KeyCode::Right => "Right".to_string(),
                KeyCode::Enter => "Enter".to_string(),
                other => format!("{other:?}"),
            };
            let mut modifiers = Vec::new();
            if key.modifiers.contains(KeyModifiers::SHIFT) {
                modifiers.push("SHIFT");
            }
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                modifiers.push("CONTROL");
            }
            if key.modifiers.contains(KeyModifiers::ALT) {
                modifiers.push("ALT");
            }
            let modifiers = if modifiers.is_empty() {
                "-".to_string()
            } else {
                modifiers.join("+")
            };
            writeln!(out, "key {kind} {code} {modifiers}")?;
            out.flush()?;
        }
    }
    let _ = disable_raw_mode();
    // SAFETY: this function owns the console input handle returned by CreateFileW.
    let _ = unsafe { CloseHandle(stdin) };
    Ok(())
}
