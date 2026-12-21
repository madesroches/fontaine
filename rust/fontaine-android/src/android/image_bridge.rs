//! The image picker's two ends in `FontaineActivity`: the native methods Java calls from its decode
//! thread with each picked image, which only queue it for the next frame, and the call that opens
//! the picker.

use std::collections::VecDeque;
use std::sync::Mutex;

use android_activity::AndroidApp;
use jni::objects::{JByteArray, JClass, JString, JValue};
use jni::sys::jint;
use jni::{EnvUnowned, jni_sig, jni_str};

use super::jni_bridge::with_activity;
use crate::composer_images::Thumb;

/// What Java reported since the last frame.
pub enum Event {
    Picked {
        label: String,
        jpeg: Vec<u8>,
        thumb: Thumb,
    },
    /// An image could not be read or the picker could not open; empty text means the picker's
    /// result was fully delivered.
    Failed(String),
}

// The critical sections are a push and a drain, so the lock cannot poison.
static PENDING: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());

fn pending() -> std::sync::MutexGuard<'static, VecDeque<Event>> {
    PENDING
        .lock()
        .expect("the pending image slot cannot poison")
}

/// Everything Java reported since the last call, oldest first.
pub fn take() -> Vec<Event> {
    pending().drain(..).collect()
}

fn read_string(env: &mut jni::Env<'_>, text: &JString) -> jni::errors::Result<String> {
    text.try_to_string(env).inspect_err(|_| {
        // A pending Java exception must be cleared or the next JNI call aborts the process.
        env.exception_clear();
    })
}

fn read_bytes(env: &mut jni::Env<'_>, bytes: &JByteArray) -> jni::errors::Result<Vec<u8>> {
    env.convert_byte_array(bytes).inspect_err(|_| {
        env.exception_clear();
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_fontaine_remote_FontaineActivity_nativeImagePicked(
    mut env: EnvUnowned,
    _class: JClass,
    label: JString,
    jpeg: JByteArray,
    w: jint,
    h: jint,
    rgba: JByteArray,
) {
    let read = env
        .with_env(|env| -> jni::errors::Result<_> {
            Ok((
                read_string(env, &label)?,
                read_bytes(env, &jpeg)?,
                read_bytes(env, &rgba)?,
            ))
        })
        .into_outcome();
    let event = match read {
        jni::Outcome::Ok((label, jpeg, rgba)) => {
            let (w, h) = (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0));
            if w == 0 || h == 0 || rgba.len() != (w as usize) * (h as usize) * 4 {
                Event::Failed(format!("cannot show {label}"))
            } else {
                Event::Picked {
                    label,
                    jpeg,
                    thumb: Thumb { w, h, rgba },
                }
            }
        }
        jni::Outcome::Err(e) => {
            log::warn!("cannot read a picked image: {e}");
            Event::Failed("cannot read a picked image".to_string())
        }
        jni::Outcome::Panic(_) => {
            log::warn!("panic while reading a picked image");
            Event::Failed("cannot read a picked image".to_string())
        }
    };
    pending().push_back(event);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_fontaine_remote_FontaineActivity_nativeImageFailed(
    mut env: EnvUnowned,
    _class: JClass,
    why: JString,
) {
    let why = match env.with_env(|env| read_string(env, &why)).into_outcome() {
        jni::Outcome::Ok(why) => why,
        _ => "cannot read a picked image".to_string(),
    };
    pending().push_back(Event::Failed(why));
}

/// Opens the picker for at most `max` images. False when Java could not be reached.
pub fn pick(app: &AndroidApp, max: usize) -> bool {
    with_activity(app, |env, activity| {
        env.call_method(
            activity,
            jni_str!("pickImages"),
            jni_sig!("(I)V"),
            &[JValue::Int(jint::try_from(max).unwrap_or(jint::MAX))],
        )?;
        Ok(())
    })
    .is_some()
}
