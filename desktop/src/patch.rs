use crate::task::{Result, Task};
use betterwx::{feature, install, store::Store};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RunningProcess {
    pub pid: u32,
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Weixin {
    pub path: String,
    pub version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub path: String,
    pub version: String,
    pub enabled: bool,
    pub supported: bool,
    pub issue: Option<String>,
    pub outdated: bool,
    pub backup: bool,
    pub backup_path: String,
}

pub fn discover() -> Result<Vec<Weixin>> {
    install::scan()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|p| {
            Ok(Weixin {
                version: install::version(&p).map_err(|e| e.to_string())?,
                path: betterwx::store::display(&p),
            })
        })
        .collect()
}

fn target(path: &str) -> Result<PathBuf> {
    let path = install::resolve(PathBuf::from(path)).map_err(|e| e.to_string())?;
    if !path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Weixin.dll"))
    {
        return Err("请选择 Weixin.exe 或 Weixin.dll".into());
    }
    path.canonicalize().map_err(|e| e.to_string())
}

fn inspect(path: &str, task: &Task) -> Result<(Store, Vec<feature::Prepared>)> {
    let path = target(path)?;
    task.record("target", &betterwx::store::display(&path));
    let mut store = Store::open(&path, &task.progress).map_err(|e| e.to_string())?;
    let prepared = feature::scan(&mut store, &task.progress).map_err(|e| e.to_string())?;
    feature::inspect(&mut store, &prepared, &task.progress).map_err(|e| e.to_string())?;
    Ok((store, prepared))
}

fn status(store: &Store, prepared: &[feature::Prepared]) -> Result<Status> {
    let patch = prepared
        .iter()
        .find(|p| p.feature.id == "revoke")
        .ok_or("找不到防撤回分析结果")?;
    let file = &store.files[&store.target];
    let issue = patch
        .issue(store)
        .cloned()
        .or_else(|| file.source_issue.clone());
    Ok(Status {
        path: betterwx::store::display(&store.target),
        version: install::version(&store.target).map_err(|e| e.to_string())?,
        enabled: patch.state(store).enabled(),
        supported: issue.is_none(),
        issue,
        outdated: patch.outdated(store),
        backup: Store::backup_exists(&store.target).map_err(|e| e.to_string())?,
        backup_path: Store::backup_path(&store.target)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .into_owned(),
    })
}

pub fn scan(path: &str, task: &Arc<Task>) -> Result<Status> {
    let (store, prepared) = inspect(path, task)?;
    status(&store, &prepared)
}

const KNOWN_WEIXIN_PROCESSES: &[&str] = &[
    "weixin.exe",
    "wechat.exe",
    "wechatappex.exe",
    "weixinext.exe",
    "weixinupdate.exe",
    "wechatutility.exe",
    "wechatocr.exe",
    "wechatplayer.exe",
];

fn normalize_win_path_str(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if let Some(rest) = s.strip_prefix("\\\\?\\") {
        s = rest.to_owned();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn normalize_win_path(path: &Path) -> String {
    normalize_win_path_str(&path.to_string_lossy())
}

fn path_in_dir(file_path: &str, dir_path: &str) -> bool {
    if file_path.is_empty() || dir_path.is_empty() {
        return false;
    }
    if file_path == dir_path {
        return true;
    }
    let Some(rest) = file_path.strip_prefix(dir_path) else {
        return false;
    };
    rest.starts_with('\\') || dir_path.ends_with('\\')
}

fn is_weixin_process(
    exe_name: &str,
    full_path: Option<&str>,
    install_dir: Option<&str>,
    xwechat_dir: Option<&str>,
) -> bool {
    let lower_name = exe_name.trim().to_ascii_lowercase();
    if KNOWN_WEIXIN_PROCESSES.contains(&lower_name.as_str()) {
        return true;
    }
    if let Some(full) = full_path {
        let norm_full = normalize_win_path_str(full);
        if install_dir.is_some_and(|dir| path_in_dir(&norm_full, dir))
            || xwechat_dir.is_some_and(|dir| path_in_dir(&norm_full, dir))
        {
            return true;
        }
    }
    false
}

fn process_sort_key(process: &RunningProcess) -> (u8, String, u32) {
    let lower = process.name.to_ascii_lowercase();
    let rank = if matches!(lower.as_str(), "weixin.exe" | "wechat.exe") {
        0
    } else {
        1
    };
    (rank, lower, process.pid)
}

pub fn format_kill_prompt(enabled: bool, processes: &[RunningProcess]) -> String {
    let action = if enabled {
        "开启防撤回"
    } else {
        "关闭防撤回"
    };
    let mut lines = Vec::new();
    for process in processes.iter().take(8) {
        lines.push(format!("• {} (PID {})", process.name, process.pid));
    }
    if processes.len() > 8 {
        lines.push(format!("• ……等共 {} 个进程", processes.len()));
    }
    format!(
        "检测到微信相关进程仍在运行：\n\n{}\n\n是否全部结束这些进程并继续{}？",
        lines.join("\n"),
        action
    )
}

#[cfg_attr(not(windows), allow(dead_code))]
fn weixin_dirs(target_dll: &Path) -> (Option<String>, Option<String>) {
    let install_dir = target_dll.parent().map(|version_dir| {
        let root = version_dir
            .parent()
            .filter(|parent| {
                parent.join("Weixin.exe").is_file() || parent.join("WeChat.exe").is_file()
            })
            .unwrap_or(version_dir);
        normalize_win_path(root)
    });
    let xwechat_dir = std::env::var_os("APPDATA")
        .map(|appdata| normalize_win_path(&PathBuf::from(appdata).join("Tencent").join("xwechat")));
    (install_dir, xwechat_dir)
}

#[cfg(windows)]
mod win_proc {
    use super::{RunningProcess, is_weixin_process, process_sort_key, weixin_dirs};
    use crate::task::Result;
    use std::{
        collections::BTreeMap,
        ffi::OsString,
        os::windows::{
            ffi::OsStringExt,
            io::{FromRawHandle, OwnedHandle},
        },
        path::{Path, PathBuf},
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, GetLastError,
            INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
                WaitForSingleObject,
            },
        },
    };

    struct SnapshotHandle(windows_sys::Win32::Foundation::HANDLE);

    impl Drop for SnapshotHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn utf16_cstr(buf: &[u16]) -> String {
        let len = buf.iter().position(|&ch| ch == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..len])
            .to_string_lossy()
            .into_owned()
    }

    fn process_image_path(pid: u32) -> Option<String> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                std::os::windows::io::AsRawHandle::as_raw_handle(&handle),
                0,
                buf.as_mut_ptr(),
                &mut size,
            )
        };
        if ok == 0 || size == 0 {
            return None;
        }
        Some(
            OsString::from_wide(&buf[..size as usize])
                .to_string_lossy()
                .into_owned(),
        )
    }

    fn snapshot_weixin_processes(target_dll: &Path) -> Result<BTreeMap<u32, String>> {
        let (install_dir, xwechat_dir) = weixin_dirs(target_dll);
        let self_pid = std::process::id();
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(format!(
                "无法枚举系统进程：{}",
                std::io::Error::last_os_error()
            ));
        }
        let _guard = SnapshotHandle(snapshot);
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut map = BTreeMap::new();
        let mut has_next = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while has_next {
            let pid = entry.th32ProcessID;
            if pid != 0 && pid != self_pid {
                let exe_name = utf16_cstr(&entry.szExeFile);
                let full_path = process_image_path(pid);
                if is_weixin_process(
                    &exe_name,
                    full_path.as_deref(),
                    install_dir.as_deref(),
                    xwechat_dir.as_deref(),
                ) {
                    map.insert(pid, exe_name);
                }
            }
            has_next = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        Ok(map)
    }

    pub fn collect_running(targets: &[PathBuf], target_dll: &Path) -> Result<Vec<RunningProcess>> {
        let self_pid = std::process::id();
        let mut map = snapshot_weixin_processes(target_dll)?;
        match betterwx::process::using(targets) {
            Ok(using_list) => {
                for proc_info in using_list {
                    if proc_info.id != 0 && proc_info.id != self_pid {
                        map.entry(proc_info.id).or_insert(proc_info.name);
                    }
                }
            }
            Err(err) => {
                if map.is_empty() {
                    return Err(format!(
                        "检测文件占用失败（如有高权限进程，请以管理员身份运行 BetterWX）：{err}"
                    ));
                }
            }
        }
        let mut list: Vec<RunningProcess> = map
            .into_iter()
            .map(|(pid, name)| RunningProcess { pid, name })
            .collect();
        list.sort_by_cached_key(process_sort_key);
        Ok(list)
    }

    pub fn terminate_one(process: &RunningProcess) -> Result<()> {
        if process.pid == 0 || process.pid == std::process::id() {
            return Ok(());
        }
        let handle =
            unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, process.pid) };
        if handle.is_null() {
            let code = unsafe { GetLastError() };
            if code == ERROR_INVALID_PARAMETER {
                return Ok(());
            }
            if code == ERROR_ACCESS_DENIED {
                return Err(format!(
                    "无法结束 {}（PID {}）：权限不足，请以管理员身份运行 BetterWX 后重试",
                    process.name, process.pid
                ));
            }
            return Err(format!(
                "无法结束 {}（PID {}）：{}",
                process.name,
                process.pid,
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        let raw = std::os::windows::io::AsRawHandle::as_raw_handle(&handle);
        if unsafe { WaitForSingleObject(raw, 0) } == WAIT_OBJECT_0 {
            return Ok(());
        }
        if unsafe { TerminateProcess(raw, 0) } == 0 {
            let err = std::io::Error::last_os_error();
            if unsafe { WaitForSingleObject(raw, 2000) } == WAIT_OBJECT_0 {
                return Ok(());
            }
            if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
                return Err(format!(
                    "无法结束 {}（PID {}）：权限不足，请以管理员身份运行 BetterWX 后重试",
                    process.name, process.pid
                ));
            }
            return Err(format!(
                "无法结束 {}（PID {}）：{err}",
                process.name, process.pid
            ));
        }
        match unsafe { WaitForSingleObject(raw, 5000) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(format!(
                "等待 {}（PID {}）退出超时，请先手动关闭该进程后重试",
                process.name, process.pid
            )),
            _ => Err(format!(
                "等待 {}（PID {}）退出失败：{}",
                process.name,
                process.pid,
                std::io::Error::last_os_error()
            )),
        }
    }

    pub fn empty_targets(targets: &[PathBuf]) -> Vec<RunningProcess> {
        let self_pid = std::process::id();
        match betterwx::process::using(targets) {
            Ok(list) => {
                let mut result: Vec<_> = list
                    .into_iter()
                    .filter(|p| p.id != 0 && p.id != self_pid)
                    .map(|p| RunningProcess {
                        pid: p.id,
                        name: p.name,
                    })
                    .collect();
                result.sort_by_cached_key(process_sort_key);
                result
            }
            Err(_) => Vec::new(),
        }
    }
}

pub fn running_weixin_processes(path: &str) -> Result<Vec<RunningProcess>> {
    #[cfg(windows)]
    {
        let target_dll = target(path)?;
        win_proc::collect_running(&[target_dll.clone()], &target_dll)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(Vec::new())
    }
}

#[cfg(windows)]
fn terminate_weixin_processes(
    targets: &[PathBuf],
    target_dll: &Path,
    task: &Task,
) -> Result<()> {
    task.message("正在结束微信进程…");
    let processes = win_proc::collect_running(targets, target_dll)?;
    for process in &processes {
        task.progress.check().map_err(|e| e.to_string())?;
        win_proc::terminate_one(process)?;
        task.record("kill-weixin", &format!("{} (PID {})", process.name, process.pid));
    }
    for _ in 0..20 {
        let remaining = win_proc::empty_targets(targets);
        if remaining.is_empty() {
            return Ok(());
        }
        for process in &remaining {
            task.progress.check().map_err(|e| e.to_string())?;
            win_proc::terminate_one(process)?;
            task.record("kill-weixin", &format!("{} (PID {})", process.name, process.pid));
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    let remaining = win_proc::empty_targets(targets);
    if !remaining.is_empty() {
        let names = remaining
            .iter()
            .map(|p| format!("{} (PID {})", p.name, p.pid))
            .collect::<Vec<_>>()
            .join("、");
        return Err(format!("微信进程尚未完全释放程序文件：{names}"));
    }
    Ok(())
}

pub fn change(path: &str, enabled: bool, terminate: bool, task: &Arc<Task>) -> Result<Status> {
    #[cfg(windows)]
    if terminate {
        let target_dll = target(path)?;
        terminate_weixin_processes(&[target_dll.clone()], &target_dll, task)?;
    }
    let (mut store, prepared) = inspect(path, task)?;
    let before = status(&store, &prepared)?;
    if let Some(issue) = before.issue {
        return Err(issue);
    }
    if before.enabled && enabled && before.outdated {
        return Err("当前防撤回补丁需要重新应用，请先关闭再开启".into());
    }
    let patch = prepared.iter().find(|p| p.feature.id == "revoke").unwrap();
    if before.enabled == enabled && !before.outdated {
        return Ok(before);
    }
    let contents = feature::change(
        &store,
        patch,
        enabled.then_some(0),
        &prepared,
        &task.progress,
    )
    .map_err(|e| e.to_string())?;
    let targets: Vec<_> = contents.keys().cloned().collect();
    #[cfg(windows)]
    {
        let using = betterwx::process::using(&targets).map_err(|e| e.to_string())?;
        if !using.is_empty() {
            if terminate {
                let target_dll = target(path)?;
                terminate_weixin_processes(&targets, &target_dll, task)?;
            } else {
                return Err("微信正在使用程序文件，请完全退出微信或重新点击开关以结束进程后重试".into());
            }
        }
        if terminate {
            for _ in 0..20 {
                if store.write_error(&targets).is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
    }
    #[cfg(not(windows))]
    let _ = terminate;
    if let Some(e) = store.write_error(&targets) {
        return Err(format!(
            "文件不可写，请退出微信，或以管理员身份重新打开。{e}"
        ));
    }
    task.progress.check().map_err(|e| e.to_string())?;
    task.cancellable.store(false, Ordering::Relaxed);
    task.record(
        "write-start",
        if enabled {
            "enable revoke"
        } else {
            "disable revoke"
        },
    );
    store
        .save(contents, &task.progress)
        .map_err(|e| e.to_string())?;
    let (after, prepared) = inspect(path, task)?;
    let result = status(&after, &prepared)?;
    if result.enabled != enabled || !result.supported {
        return Err("写入后检查未通过，请复制诊断信息".into());
    }
    task.record(
        "write-verified",
        if enabled { "enabled" } else { "disabled" },
    );
    Ok(result)
}

pub fn pick() -> Result<Option<String>> {
    install::pick()
        .map(|p| p.map(|p| betterwx::store::display(Path::new(&p))))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_win_path_handles_extended_prefix_slashes_and_case() {
        assert_eq!(
            normalize_win_path_str(r"\\?\D:\Program Files\Tencent\WeChat\"),
            r"d:\program files\tencent\wechat"
        );
        assert_eq!(
            normalize_win_path_str("C:/Users/Test/AppData/Roaming/Tencent/xwechat/"),
            r"c:\users\test\appdata\roaming\tencent\xwechat"
        );
    }

    #[test]
    fn weixin_process_detection_matches_weixin_and_avoids_qq() {
        let install_dir = Some(r"d:\program files\tencent\wechat");
        let xwechat_dir = Some(r"c:\users\authw\appdata\roaming\tencent\xwechat");

        assert!(is_weixin_process("Weixin.exe", None, install_dir, xwechat_dir));
        assert!(is_weixin_process("WeChatAppEx.exe", None, install_dir, xwechat_dir));
        assert!(is_weixin_process(
            "crashpad_handler.exe",
            Some(r"D:\Program Files\Tencent\WeChat\4.2.1.11\crashpad_handler.exe"),
            install_dir,
            xwechat_dir
        ));
        assert!(is_weixin_process(
            "shareSender.exe",
            Some(r"C:\Users\authw\AppData\Roaming\Tencent\xwechat\xplugin\plugins\WinWeixinShare\shareSender.exe"),
            install_dir,
            xwechat_dir
        ));

        assert!(!is_weixin_process(
            "QQ.exe",
            Some(r"C:\Program Files\Tencent\QQNT\QQ.exe"),
            install_dir,
            xwechat_dir
        ));
        assert!(!is_weixin_process(
            "crashpad_handler.exe",
            Some(r"C:\Program Files\Tencent\QQNT\versions\crashpad_handler.exe"),
            install_dir,
            xwechat_dir
        ));
        assert!(!is_weixin_process(
            "BetterWX.exe",
            Some(r"C:\develop\BetterWX\release\BetterWX.exe"),
            install_dir,
            xwechat_dir
        ));
        assert!(!is_weixin_process(
            "helper.exe",
            Some(r"D:\Program Files\Tencent\WeChatTools\helper.exe"),
            install_dir,
            xwechat_dir
        ));
    }

    #[test]
    fn format_kill_prompt_covers_enable_disable_and_truncation() {
        let two = vec![
            RunningProcess {
                pid: 100,
                name: "Weixin.exe".into(),
            },
            RunningProcess {
                pid: 200,
                name: "WeChatAppEx.exe".into(),
            },
        ];
        let enable_msg = format_kill_prompt(true, &two);
        assert!(enable_msg.contains("Weixin.exe (PID 100)"));
        assert!(enable_msg.contains("继续开启防撤回"));

        let disable_msg = format_kill_prompt(false, &two);
        assert!(disable_msg.contains("继续关闭防撤回"));

        let many: Vec<_> = (1..=10)
            .map(|i| RunningProcess {
                pid: i,
                name: format!("proc{i}.exe"),
            })
            .collect();
        let many_msg = format_kill_prompt(true, &many);
        assert!(many_msg.contains("proc8.exe (PID 8)"));
        assert!(!many_msg.contains("proc9.exe (PID 9)"));
        assert!(many_msg.contains("等共 10 个进程"));
    }
}
