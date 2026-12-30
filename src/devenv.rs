//! Development environments that are running (servers of Node, PHP, Python…), grouped
//! by project, with their memory and their ports, and the way to close them.
//!
//! What counts as an environment:
//! - A process of a runtime (node, php, python…) started from a console (PowerShell,
//!   bash, cmd, Windows Terminal…), or left an orphan because the terminal or the
//!   agent that started it is gone. It goes up through the parents while they are
//!   still runtimes. `npm` → `cmd /c` → `node vite` is a single instance, and its
//!   root is `npm`.
//! - What hangs directly from an app (an editor, an assistant, a browser…) is an
//!   internal piece of it, like the MCP servers, and it does not count. Neither does
//!   anything that mentions "mcp" in its command line.
//! - In a temporary or hidden folder (`Temp`, `AppData`, `.cache`…) it only counts if
//!   it listens on a port, because agents run loose scripts there.
//! - The project is the working folder of the root, going up to the one that has
//!   `.git` (or, without one, a `package.json`, a `composer.json`…).
//!
//! A pass reads all the processes at once with `NtQuerySystemInformation` (without
//! opening any). Only the runtimes are opened, once each, to read their command line
//! and their folder (which are cached).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Wdk::System::Threading::{
    NtQueryInformationProcess, ProcessBasicInformation, ProcessCommandLineInformation,
};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ, TerminateProcess,
};

/// Programs that run the code of a project. `cmd.exe` only when it is a go-between
/// (`cmd /c …`, as npm uses it).
const RUNTIMES: &[&str] = &[
    "node.exe", "php.exe", "php-cgi.exe", "python.exe", "pythonw.exe", "py.exe", "uv.exe", "uvx.exe",
    "bun.exe", "deno.exe", "ruby.exe", "java.exe", "dotnet.exe", "cmd.exe",
];

/// Consoles that somebody starts an environment from (or an agent with its terminal
/// tool).
const SHELLS: &[&str] = &[
    "powershell.exe", "pwsh.exe", "bash.exe", "sh.exe", "zsh.exe", "fish.exe", "nu.exe", "cmd.exe",
    "windowsterminal.exe", "openconsole.exe", "conhost.exe", "mintty.exe", "explorer.exe",
];

/// What has just started does not count yet. That way short commands (`npm test`, a
/// script…) do not blink in the bar.
const MIN_AGE_SECS: i64 = 15;

/// Listening ports from here on are ephemeral, not those of a server.
const MAX_PORT: u16 = 49152;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ProcId {
    pub pid: u32,
    /// Creation time, which tells a process from another one that reuses its pid.
    pub created: i64,
}

#[derive(Clone, Debug)]
pub struct Env {
    pub name: String,
    pub dir: PathBuf,
    /// Roots. Each one is an instance (three `npm run dev`, for example).
    pub roots: Vec<ProcId>,
    pub processes: usize,
    pub bytes: u64,
    pub ports: Vec<u16>,
    /// How the oldest instance that listens on a port was started, the working folder and
    /// command line of its root (to learn how to start it). `None` if nothing listens, as
    /// some tests or a loose script are not an environment worth remembering.
    pub launch: Option<(PathBuf, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub envs: Vec<Env>,
    /// Memory of the virtual machine of WSL (and Docker), if it is on.
    pub wsl: Option<u64>,
    /// Docker Desktop is open, and shutting down WSL closes it too.
    pub docker: bool,
}

impl Snapshot {
    /// What the bar counts.
    pub fn count(&self) -> usize {
        self.envs.len() + usize::from(self.wsl.is_some())
    }
}

struct Proc {
    id: ProcId,
    ppid: u32,
    /// Name of the executable in lower case.
    name: String,
    bytes: u64,
}

#[derive(Default)]
struct Detail {
    cmdline: String,
    cwd: Option<PathBuf>,
}

#[derive(Default)]
pub struct Scanner {
    details: HashMap<ProcId, Detail>,
    projects: HashMap<PathBuf, Option<PathBuf>>,
    /// Projects that were just started from the bar. They count right away, without
    /// waiting for `MIN_AGE_SECS`.
    pub eager: HashSet<PathBuf>,
}

impl Scanner {
    pub fn scan(&mut self) -> Snapshot {
        let procs = processes();
        let now = now_filetime();
        let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.id.pid, p)).collect();
        // The real parent. The pid exists and is older than the child (otherwise, the parent
        // died and another process took its pid).
        let parent = |p: &Proc| by_pid.get(&p.ppid).copied().filter(|q| q.id.created <= p.id.created && q.id.pid != p.id.pid);
        let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
        for p in &procs {
            if let Some(q) = parent(p) {
                children.entry(q.id.pid).or_default().push(p);
            }
        }

        let wsl = procs
            .iter()
            .filter(|p| p.name == "vmmemwsl" || p.name == "vmmemwsl.exe")
            .map(|p| p.bytes)
            .reduce(|a, b| a + b);
        let docker = procs.iter().any(|p| is_docker(&p.name));

        // Only the runtimes are opened (and their caches are trimmed to the living).
        let alive: HashSet<ProcId> = procs.iter().map(|p| p.id).collect();
        self.details.retain(|id, _| alive.contains(id));
        for p in procs.iter().filter(|p| RUNTIMES.contains(&p.name.as_str())) {
            self.details.entry(p.id).or_insert_with(|| read_detail(p.id.pid));
        }
        let details = &self.details;
        let is_runtime = |p: &Proc| {
            RUNTIMES.contains(&p.name.as_str())
                && (p.name != "cmd.exe" || details.get(&p.id).is_some_and(|d| is_cmd_c(&d.cmdline)))
        };

        let mut groups: HashMap<PathBuf, Env> = HashMap::new();
        // Each root (project, creation time, working folder, command line), and which one
        // each pid belongs to, to share out the ports.
        let mut roots: Vec<(PathBuf, i64, PathBuf, String)> = Vec::new();
        let mut owner: HashMap<u32, usize> = HashMap::new();
        for p in procs.iter().filter(|p| is_runtime(p)) {
            let up = parent(p);
            if up.is_some_and(|q| is_runtime(q)) {
                continue; // it is not the root
            }
            if up.is_some_and(|q| !SHELLS.contains(&q.name.as_str())) {
                continue; // internal piece of an app
            }
            // The root and everything that hangs from it.
            let mut members = vec![p];
            let mut i = 0;
            while i < members.len() {
                if let Some(kids) = children.get(&members[i].id.pid) {
                    members.extend(kids.iter().copied());
                }
                i += 1;
            }
            let mentions_mcp = members.iter().any(|m| {
                details.get(&m.id).is_some_and(|d| d.cmdline.to_lowercase().contains("mcp"))
            });
            if mentions_mcp {
                continue;
            }
            let Some(cwd) = members.iter().find_map(|m| details.get(&m.id).and_then(|d| d.cwd.clone())) else {
                continue;
            };
            let Some(dir) = self
                .projects
                .entry(cwd.clone())
                .or_insert_with(|| project_dir(&cwd))
                .clone()
            else {
                continue;
            };
            if now - p.id.created < MIN_AGE_SECS * 10_000_000 && !self.eager.contains(&dir) {
                continue;
            }
            let env = groups.entry(dir.clone()).or_insert_with(|| Env {
                name: dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned()),
                dir: dir.clone(),
                roots: Vec::new(),
                processes: 0,
                bytes: 0,
                ports: Vec::new(),
                launch: None,
            });
            env.roots.push(p.id);
            env.processes += members.len();
            env.bytes += members.iter().map(|m| m.bytes).sum::<u64>();
            owner.extend(members.iter().map(|m| (m.id.pid, roots.len())));
            let detail = details.get(&p.id);
            roots.push((
                dir,
                p.id.created,
                detail.and_then(|d| d.cwd.clone()).unwrap_or(cwd),
                detail.map(|d| d.cmdline.clone()).unwrap_or_default(),
            ));
        }

        if !groups.is_empty() {
            // Roots with some server port listening.
            let mut serving: Vec<usize> = Vec::new();
            for (pid, port) in listening_ports() {
                let Some(&root) = owner.get(&pid) else {
                    continue;
                };
                if port >= MAX_PORT {
                    continue;
                }
                if !serving.contains(&root) {
                    serving.push(root);
                }
                if let Some(env) = groups.get_mut(&roots[root].0) {
                    if !env.ports.contains(&port) {
                        env.ports.push(port);
                    }
                }
            }
            // From the oldest to the newest, and the first one stays.
            serving.sort_by_key(|&root| roots[root].1);
            for root in serving {
                let (dir, _, cwd, cmdline) = &roots[root];
                if let Some(env) = groups.get_mut(dir).filter(|env| env.launch.is_none() && !cmdline.is_empty()) {
                    env.launch = Some((cwd.clone(), cmdline.clone()));
                }
            }
        }

        // In a throwaway folder (the scratchpad of an agent…) only what serves something
        // counts. A loose script is not an environment.
        let mut envs: Vec<Env> = groups
            .into_values()
            .filter(|env| !env.ports.is_empty() || !disposable(&env.dir))
            .collect();
        for env in &mut envs {
            env.ports.sort_unstable();
        }
        envs.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        let known: HashSet<&PathBuf> = self.details.values().filter_map(|d| d.cwd.as_ref()).collect();
        self.projects.retain(|cwd, _| known.contains(cwd));
        Snapshot { envs, wsl, docker }
    }
}

/// `cmd /c …` runs a command and ends, so it is a go-between, not a console.
fn is_cmd_c(cmdline: &str) -> bool {
    cmdline.to_lowercase().contains("/c ")
}

fn now_filetime() -> i64 {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

/// Does the path go through a throwaway folder? The temporary ones, those with the
/// data of programs and the hidden ones (`.cache`, `.claude`…), where agents leave
/// their scratchpads and worktrees.
pub fn disposable(dir: &Path) -> bool {
    dir.components().any(|c| {
        let std::path::Component::Normal(name) = c else {
            return false;
        };
        let name = name.to_string_lossy().to_lowercase();
        name.starts_with('.') || matches!(name.as_str(), "appdata" | "temp" | "tmp" | "node_modules" | "vendor")
    })
}

/// Folder of the project, the one of the repository (`.git`) if there is one.
/// Otherwise, the closest one with a manifest. Otherwise, the working folder itself,
/// unless it is the home of the user or one of the system.
pub fn project_dir(cwd: &Path) -> Option<PathBuf> {
    const MANIFESTS: &[&str] = &[
        "package.json", "composer.json", "artisan", "pyproject.toml", "requirements.txt", "manage.py",
        "Cargo.toml", "go.mod", "deno.json", "Gemfile", "pom.xml",
    ];
    let cwd = real_case(cwd);
    let cwd = cwd.as_path();
    let lower = cwd.to_string_lossy().to_lowercase();
    let system = ["c:\\windows", "c:\\program files"];
    if system.iter().any(|s| lower.starts_with(s)) {
        return None;
    }
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let mut manifest = None;
    for dir in cwd.ancestors() {
        if Some(dir) == home.as_deref() || dir.parent().is_none() {
            break;
        }
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        if manifest.is_none() && MANIFESTS.iter().any(|m| dir.join(m).exists()) {
            manifest = Some(dir.to_path_buf());
        }
    }
    let is_home_or_root = Some(cwd) == home.as_deref() || cwd.parent().is_none();
    manifest.or_else(|| (!is_home_or_root).then(|| cwd.to_path_buf()))
}

/// The path with the capitals that it has on disk. Windows does not care and each
/// console writes the folder in its own way (`C:\code` and `C:\Code`). Without this,
/// the same project would come up twice.
fn real_case(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) => out.push(format!("{}:", d.to_ascii_uppercase() as char)),
                _ => out.push(part),
            },
            Component::Normal(name) => {
                let wanted = name.to_string_lossy().to_lowercase();
                let found = std::fs::read_dir(&out).ok().and_then(|entries| {
                    entries.flatten().map(|e| e.file_name()).find(|n| n.to_string_lossy().to_lowercase() == wanted)
                });
                out.push(found.as_deref().unwrap_or(name));
            }
            other => out.push(other),
        }
    }
    out
}

// ---------- Reading processes ----------

/// All the processes with their parent, creation time and private memory (what the
/// Task Manager shows), without opening any.
fn processes() -> Vec<Proc> {
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let mut size: u32 = 1 << 20;
    let buf = loop {
        // u64 so that the buffer is aligned to 8 bytes.
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let mut needed = 0u32;
        let status = unsafe {
            NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), size, &mut needed)
        };
        if status.0 == STATUS_INFO_LENGTH_MISMATCH && size < (64 << 20) {
            size = needed.max(size) + (256 << 10);
            continue;
        }
        if status.is_err() {
            return Vec::new();
        }
        break buf;
    };
    // SYSTEM_PROCESS_INFORMATION in x64 (the fields that are used).
    let base = buf.as_ptr().cast::<u8>();
    let mut list = Vec::with_capacity(512);
    let mut offset = 0usize;
    unsafe {
        loop {
            let entry = base.add(offset);
            let read_u32 = |at: usize| entry.add(at).cast::<u32>().read_unaligned();
            let read_u64 = |at: usize| entry.add(at).cast::<u64>().read_unaligned();
            let next = read_u32(0x00) as usize;
            let private = read_u64(0x08);
            let created = read_u64(0x20) as i64;
            let name_len = entry.add(0x38).cast::<u16>().read_unaligned() as usize / 2;
            let name_ptr = read_u64(0x40) as *const u16;
            let pid = read_u64(0x50) as u32;
            let ppid = read_u64(0x58) as u32;
            let working_set = read_u64(0x90);
            let name = if name_ptr.is_null() || name_len == 0 {
                String::new()
            } else {
                String::from_utf16_lossy(std::slice::from_raw_parts(name_ptr, name_len)).to_lowercase()
            };
            if pid != 0 {
                list.push(Proc {
                    id: ProcId { pid, created },
                    ppid,
                    name,
                    bytes: if private > 0 { private } else { working_set },
                });
            }
            if next == 0 {
                break;
            }
            offset += next;
        }
    }
    list
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> Option<Handle> {
    unsafe { OpenProcess(access, false, pid).ok().map(Handle) }
}

fn read_detail(pid: u32) -> Detail {
    let full = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ);
    let Some(h) = full.or_else(|| open(pid, PROCESS_QUERY_LIMITED_INFORMATION)) else {
        return Detail::default();
    };
    Detail { cmdline: command_line(&h).unwrap_or_default(), cwd: current_dir(&h) }
}

fn command_line(h: &Handle) -> Option<String> {
    unsafe {
        let mut needed = 0u32;
        let _ = NtQueryInformationProcess(h.0, ProcessCommandLineInformation, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 || needed > (1 << 20) {
            return None;
        }
        let mut buf = vec![0u64; needed as usize / 8 + 1];
        let status = NtQueryInformationProcess(
            h.0,
            ProcessCommandLineInformation,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        if status.is_err() {
            return None;
        }
        // UNICODE_STRING followed by the text.
        let base = buf.as_ptr().cast::<u8>();
        let len = base.cast::<u16>().read_unaligned() as usize / 2;
        let ptr = base.add(8).cast::<usize>().read_unaligned() as *const u16;
        if ptr.is_null() {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)))
    }
}

/// Working folder, read from the PEB of the process (there is no public API).
fn current_dir(h: &Handle) -> Option<PathBuf> {
    #[repr(C)]
    #[derive(Default)]
    struct BasicInfo {
        exit_status: i32,
        peb: usize,
        affinity: usize,
        base_priority: i32,
        pid: usize,
        parent: usize,
    }
    unsafe {
        let mut info = BasicInfo::default();
        let mut len = 0u32;
        let status = NtQueryInformationProcess(
            h.0,
            ProcessBasicInformation,
            (&mut info as *mut BasicInfo).cast(),
            size_of::<BasicInfo>() as u32,
            &mut len,
        );
        if status.is_err() || info.peb == 0 {
            return None;
        }
        let read = |at: usize, out: *mut c_void, size: usize| {
            ReadProcessMemory(h.0, at as *const c_void, out, size, None).is_ok()
        };
        // PEB.ProcessParameters (0x20) → CurrentDirectory.DosPath (0x38).
        let mut params = 0usize;
        if !read(info.peb + 0x20, (&mut params as *mut usize).cast(), 8) || params == 0 {
            return None;
        }
        let mut unicode = [0u8; 16];
        if !read(params + 0x38, unicode.as_mut_ptr().cast(), 16) {
            return None;
        }
        let len = u16::from_le_bytes([unicode[0], unicode[1]]) as usize / 2;
        let ptr = usize::from_le_bytes(unicode[8..16].try_into().ok()?);
        if len == 0 || len > 4096 || ptr == 0 {
            return None;
        }
        let mut text = vec![0u16; len];
        if !read(ptr, text.as_mut_ptr().cast(), len * 2) {
            return None;
        }
        let path = String::from_utf16_lossy(&text);
        let trimmed = path.trim_end_matches('\\');
        // "C:\" stays as it is, and the rest without the final backslash.
        Some(PathBuf::from(if trimmed.ends_with(':') { path.as_str() } else { trimmed }))
    }
}

/// TCP ports that are listening, and the pid of who has them.
pub fn listening_ports() -> Vec<(u32, u16)> {
    const AF_INET: u32 = 2;
    const AF_INET6: u32 = 23;
    let mut out = Vec::new();
    for family in [AF_INET, AF_INET6] {
        let mut size = 0u32;
        unsafe {
            let _ = GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0);
            if size == 0 {
                continue;
            }
            let mut buf = vec![0u64; size as usize / 8 + 1];
            if GetExtendedTcpTable(Some(buf.as_mut_ptr().cast()), &mut size, false, family, TCP_TABLE_OWNER_PID_LISTENER, 0) != 0 {
                continue;
            }
            let base = buf.as_ptr().cast::<u8>();
            let count = base.cast::<u32>().read_unaligned() as usize;
            // The rows start after the counter (aligned to 4).
            let rows = base.add(4);
            for i in 0..count {
                let (pid, port) = if family == AF_INET {
                    let row = rows.cast::<MIB_TCPROW_OWNER_PID>().add(i).read_unaligned();
                    (row.dwOwningPid, row.dwLocalPort)
                } else {
                    let row = rows.cast::<MIB_TCP6ROW_OWNER_PID>().add(i).read_unaligned();
                    (row.dwOwningPid, row.dwLocalPort)
                };
                out.push((pid, u16::from_be(port as u16)));
            }
        }
    }
    out
}

// ---------- Actions ----------

/// Exit code of what macwin closes, the same that Ctrl+C leaves
/// (`STATUS_CONTROL_C_EXIT`), so that the terminal tab of an environment started from
/// the bar knows that it was not an error.
pub const CLOSED_EXIT_CODE: u32 = 0xC000_013A;

/// Closes an environment, that is, each root that is still the same one (same pid and creation
/// time) and everything that hangs from it right now, from the leaves up. Returns the
/// ones it closed, which may take a moment to be gone (`any_alive`).
pub fn kill(env: &Env) -> Vec<ProcId> {
    let procs = processes();
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.id.pid, p)).collect();
    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in &procs {
        if let Some(q) = by_pid.get(&p.ppid).filter(|q| q.id.created <= p.id.created && q.id.pid != p.id.pid) {
            children.entry(q.id.pid).or_default().push(p);
        }
    }
    let mut order: Vec<ProcId> = Vec::new();
    for root in &env.roots {
        if by_pid.get(&root.pid).is_none_or(|p| p.id != *root) {
            continue;
        }
        let start = order.len();
        order.push(*root);
        let mut i = start;
        while i < order.len() {
            if let Some(kids) = children.get(&order[i].pid) {
                order.extend(kids.iter().map(|k| k.id));
            }
            i += 1;
        }
    }
    let mut killed = Vec::new();
    for id in order.iter().rev() {
        let Some(h) = open(id.pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION) else {
            continue;
        };
        if creation_time(&h) != Some(id.created) {
            continue;
        }
        if unsafe { TerminateProcess(h.0, CLOSED_EXIT_CODE) }.is_ok() {
            killed.push(*id);
        }
    }
    crate::log::log(&format!("environment closed: {} ({} processes)", env.dir.display(), killed.len()));
    killed
}

/// Is any of these processes still there? Until they are gone, their ports are taken.
pub fn any_alive(ids: &[ProcId]) -> bool {
    processes().iter().any(|p| ids.contains(&p.id))
}

fn creation_time(h: &Handle) -> Option<i64> {
    let (mut created, mut exit, mut kernel, mut user) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(h.0, &mut created, &mut exit, &mut kernel, &mut user).ok()? };
    Some(((created.dwHighDateTime as i64) << 32) | created.dwLowDateTime as i64)
}

/// Processes of Docker Desktop that turn the virtual machine on again.
fn is_docker(name: &str) -> bool {
    matches!(name, "docker desktop.exe" | "com.docker.backend.exe")
}

/// Shuts down the virtual machine of WSL. If Docker Desktop is open, it stops first
/// (its backend turns the VM on again a second after `wsl --shutdown`). In a separate
/// thread, because stopping Docker takes a few seconds.
pub fn shutdown_wsl() {
    std::thread::spawn(|| {
        if processes().iter().any(|p| is_docker(&p.name)) {
            // Politely. If it gets stuck (it happens while the VM is still starting), by force.
            if !docker(&["desktop", "stop", "--timeout", "20"]) && !docker(&["desktop", "stop", "--force", "--timeout", "20"]) {
                crate::log::log("Docker Desktop could not be stopped");
            }
        }
        match hidden("wsl.exe").arg("--shutdown").status() {
            Ok(s) if s.success() => crate::log::log("WSL is off"),
            Ok(s) => crate::log::log(&format!("wsl --shutdown: {s}")),
            Err(e) => crate::log::log(&format!("wsl --shutdown: {e}")),
        }
    });
}

/// Runs the Docker CLI and waits. `true` if it ends well.
fn docker(args: &[&str]) -> bool {
    let installed = std::env::var_os("ProgramFiles")
        .map(|p| PathBuf::from(p).join(r"Docker\Docker\resources\bin\docker.exe"));
    let exe = installed.filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from("docker.exe"));
    match hidden(exe).args(args).status() {
        Ok(s) => {
            crate::log::log(&format!("docker {}: {s}", args.join(" ")));
            s.success()
        }
        Err(e) => {
            crate::log::log(&format!("docker {}: {e}", args.join(" ")));
            false
        }
    }
}

/// A process without a console window.
fn hidden(exe: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new(exe);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd
}

/// "370 MB", "2.7 GB" (with a comma in Spanish).
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb < 1000.0 {
        format!("{} MB", mb.round() as u64)
    } else {
        format!("{:.1} GB", mb / 1024.0).replace('.', crate::i18n::t(".", ","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes() {
        assert_eq!(format_bytes(370 * 1024 * 1024), "370 MB");
        assert_eq!(format_bytes(2_900_000_000).replace(',', "."), "2.7 GB");
    }

    #[test]
    fn cmd_as_launcher() {
        assert!(is_cmd_c(r#"C:\WINDOWS\system32\cmd.exe /d /s /c "vite""#));
        assert!(!is_cmd_c(r#""C:\WINDOWS\system32\cmd.exe" "#));
    }

    #[test]
    fn same_folder_whatever_the_case() {
        let base = std::env::temp_dir().join(format!("macwin-case-{}", std::process::id()));
        let real = base.join("Projects").join("MySite");
        std::fs::create_dir_all(&real).unwrap();
        let typed = PathBuf::from(real.to_string_lossy().to_lowercase());
        let fixed = real_case(&typed);
        let _ = std::fs::remove_dir_all(&base);
        assert!(fixed.ends_with(r"Projects\MySite"), "{}", fixed.display());
        assert_eq!(fixed, real_case(&real));
        assert_eq!(real_case(Path::new(r"c:\not-there\Nothing")), PathBuf::from(r"C:\not-there\Nothing"));
    }

    #[test]
    fn this_process_is_readable() {
        let pid = std::process::id();
        let procs = processes();
        assert!(procs.iter().any(|p| p.id.pid == pid));
        let detail = read_detail(pid);
        assert!(!detail.cmdline.is_empty());
        assert_eq!(detail.cwd, std::env::current_dir().ok());
    }
}
