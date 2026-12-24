//! Knows which programs an installer or uninstaller has started, and which are still running.
use crate::places::APP;
use crate::typed;
use std::ffi::c_void;
use std::io::{IsTerminal, stderr, stdin};
use std::mem::{offset_of, size_of, zeroed};
use std::ptr::null;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

/// Everything this program starts, and everything those programs start.
pub struct Group(HANDLE);

impl Group {
    /// Puts this program into a new group. What it starts from now on joins by itself.
    pub fn new() -> Option<Group> {
        // SAFETY: both pointers may be null, which means a group without a name.
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return None;
        }
        let group = Group(handle);
        // SAFETY: this struct is only numbers and null pointers, for which zeros are fine.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        // Some installers start programs outside of any group. Without this, they would fail.
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        // SAFETY: the pointer and the size belong to `limits`, which outlives the calls.
        let joined = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast::<c_void>(),
                size_of_val(&limits) as u32,
            ) != 0
                && AssignProcessToJobObject(handle, GetCurrentProcess()) != 0
        };
        joined.then_some(group)
    }

    /// Many installers and uninstallers start a second program that does the work, and end right away.
    /// Says whether those have ended too, or the user or `is_over` says that it's done.
    pub fn wait_for_the_rest(&self, what: &str, is_over: impl Fn() -> bool) -> bool {
        const LONGEST: Duration = Duration::from_secs(600);
        let start = Instant::now();
        let someone_is_here = stdin().is_terminal() && stderr().is_terminal();
        let mut told = false;
        loop {
            let mut running = self.others();
            if running.is_empty() || is_over() {
                return true;
            }
            if !told && start.elapsed() > Duration::from_secs(1) {
                told = true;
                running.sort();
                running.dedup();
                let names = crate::report::clean(&running.join(", "));
                eprintln!("{APP}: waiting for programs that the {what}er started: {names}");
                if someone_is_here {
                    eprintln!("{APP}: If the {what} is done, press Enter to stop waiting.");
                }
            }
            if someone_is_here && told && typed::pressed_enter() {
                return true;
            }
            if !someone_is_here && start.elapsed() > LONGEST {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Names of the other programs that are still running.
    pub fn others(&self) -> Vec<String> {
        const MOST: usize = 1000;
        const START: usize = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        const { assert!(START.is_multiple_of(size_of::<usize>())) };
        let first = START / size_of::<usize>();
        let mut list = vec![0usize; first + MOST];
        // SAFETY: the pointer and the size belong to `list`, which is aligned for the numbers in
        // it. If there are more than fit, the call fails but still fills the list.
        let listed = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(&list[..]) as u32,
                std::ptr::null_mut(),
            );
            let head = list.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            (*head).NumberOfProcessIdsInList as usize
        };
        let us = std::process::id() as usize;
        let ids = list[first..].iter().take(listed).filter(|id| **id != us);
        // Windows adds this one to show a terminal window. It ends with the program in it.
        let is_real = |name: &String| !name.eq_ignore_ascii_case("conhost.exe");
        ids.filter_map(|id| name_of(*id as u32))
            .filter(is_real)
            .collect()
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and isn't used after this. The programs keep running.
        unsafe { CloseHandle(self.0) };
    }
}

/// The file name of a running program, or nothing if it has just ended.
fn name_of(id: u32) -> Option<String> {
    // SAFETY: takes plain numbers. The handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    if handle.is_null() {
        return None;
    }
    let mut text = [0u16; 1024];
    let mut length = text.len() as u32;
    // SAFETY: `length` is the size of `text`, and both outlive the call.
    let found = unsafe {
        let found = QueryFullProcessImageNameW(handle, 0, text.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        found != 0
    };
    let path = String::from_utf16_lossy(&text[..length as usize]);
    found.then(|| path.rsplit('\\').next().unwrap_or_default().to_string())
}
