use std::{collections::HashSet, io};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::*,
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ},
    },
};

fn working_set(pid: u32) -> Option<usize> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let ok = GetProcessMemoryInfo(
            process,
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        );
        CloseHandle(process);
        (ok != 0).then_some(counters.WorkingSetSize)
    }
}
pub(super) fn snapshot() -> io::Result<(usize, usize, String)> {
    let exe = std::env::current_exe()?;
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let mut launchers = HashSet::new();
    let mut tree = HashSet::new();
    let mut parents = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snapshot, &mut entry);
        while ok != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let image = String::from_utf16_lossy(&entry.szExeFile[..end]);
            let pid = entry.th32ProcessID;
            if image.eq_ignore_ascii_case(&name) {
                launchers.insert(pid);
            } else {
                parents.push((pid, entry.th32ParentProcessID));
            }
            ok = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    let count = launchers.len();
    let ram = working_set(std::process::id()).unwrap_or_default();
    if !super::active() {
        return Ok((ram, count, String::new()));
    }
    tree.insert(std::process::id());
    loop {
        let before = tree.len();
        for &(pid, parent) in &parents {
            if tree.contains(&parent) {
                tree.insert(pid);
            }
        }
        if before == tree.len() {
            break;
        }
    }
    tree.remove(&std::process::id());
    let mut total = 0;
    let mut missing = false;
    let mut group = |ids: &HashSet<u32>| {
        let mut sum = 0;
        for &pid in ids {
            if let Some(ws) = working_set(pid) {
                sum += ws
            } else {
                missing = true
            }
        }
        total += sum;
        format!("{} / {:.1} MiB", ids.len(), sum as f64 / 1048576.)
    };
    let a = group(&launchers);

    let c = group(&tree);
    let summary = format!(
        "Skill Hub  {a}     Children  {c}     Total  {} / {:.1} MiB{}",
        count + tree.len(),
        total as f64 / 1048576.,
        if missing { "*" } else { "" }
    );
    Ok((ram, count, summary))
}
