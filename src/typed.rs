//! Reads a line that the user types, without having to wait for it.
use std::io::stdin;
#[cfg(windows)]
use std::sync::mpsc::TryRecvError;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, PoisonError};
use std::thread;

/// A line that is being waited for. The next question gets it, so that nothing typed is lost.
static WAITING: Mutex<Option<Receiver<String>>> = Mutex::new(None);

fn start() -> Receiver<String> {
    let (send, receive) = channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = stdin().read_line(&mut line);
        let _ = send.send(line);
    });
    receive
}

/// Whether the user has pressed Enter since this was first asked.
#[cfg(windows)]
pub fn pressed_enter() -> bool {
    let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = waiting.get_or_insert_with(start).try_recv();
    let done = answer != Err(TryRecvError::Empty);
    if done {
        *waiting = None;
    }
    done
}

/// Waits for a line. It is empty if there is nobody to type one.
pub fn line() -> String {
    let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    let answer = waiting.get_or_insert_with(start).recv();
    *waiting = None;
    answer.unwrap_or_default()
}
