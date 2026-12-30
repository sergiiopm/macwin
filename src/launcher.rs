//! Environments that macwin knows how to start from the bar.
//!
//! The list fills itself, but only with real projects. What is seen running (started
//! by you or by an agent) is written down when it is a server (something of its own
//! listens on a port) and its folder is the one of a project, not a temporary one, a
//! scratchpad or a worktree. Some tests, a `composer install` or a loose script are not
//! written down. The command that is kept is the usual one of the folder (`composer
//! dev`, `npm run dev`…) and, if none can be worked out, the one that was seen. Those
//! that are not pinned are forgotten after `FORGET_DAYS` days without being used. A
//! folder can also be added by hand.
//!
//! It is kept in `%APPDATA%\macwin\projects.txt`, one project per line, which can be
//! edited by hand.
//!
//! ```text
//! * | 2026-11-17 | C:\code\shop | http://localhost:8000 | composer dev
//! ```
//!
//! pinned (`*`) or not (`-`) | last use | folder where it is started | address that
//! opens when it starts (if empty, the first port) | PowerShell command.
//!
//! The command goes to a tab of Windows Terminal (all of them in the same window,
//! "macwin"). If it stops with an error, the tab stays open to see what happened. If
//! it is closed from the bar or with Ctrl+C, the tab closes by itself.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::devenv::{self, Env};
use crate::i18n::t;

/// Days without being used after which an environment that is not pinned is forgotten.
const FORGET_DAYS: i64 = 30;
/// How many recent ones (not pinned) the menu shows.
pub const MAX_RECENT: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub pinned: bool,
    /// Last day that it was seen running (days since 1970).
    pub last_used: i64,
    /// Folder where the command is run.
    pub cwd: PathBuf,
    /// What to open in the browser when it is ready (if empty, the first port).
    pub url: String,
    pub command: String,
    /// Folder of the project (the one of the repository), the same that `devenv` uses.
    pub dir: PathBuf,
    pub name: String,
}

impl Project {
    fn new(pinned: bool, last_used: i64, cwd: PathBuf, url: String, command: String) -> Self {
        let dir = devenv::project_dir(&cwd).unwrap_or_else(|| cwd.clone());
        let name = dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned());
        Project { pinned, last_used, cwd, url, command, dir, name }
    }

    fn line(&self) -> String {
        format!(
            "{} | {} | {} | {} | {}",
            if self.pinned { "*" } else { "-" },
            format_date(self.last_used),
            self.cwd.display(),
            self.url,
            self.command
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        // The command goes last, because it may have a "|".
        let mut parts = line.splitn(5, '|').map(str::trim);
        let pinned = parts.next()? == "*";
        let last_used = parse_date(parts.next()?).unwrap_or_else(today);
        let cwd = PathBuf::from(parts.next().filter(|p| !p.is_empty())?);
        let url = parts.next().unwrap_or_default().to_string();
        let command = parts.next().unwrap_or_default().to_string();
        Some(Project::new(pinned, last_used, cwd, url, command))
    }
}

#[derive(Default)]
pub struct Catalog {
    projects: Vec<Project>,
    /// Modification time of the file when it was read. If it changes, it is read again.
    stamp: Option<SystemTime>,
    /// Removed from the list while they were still running. They are not written down
    /// again until they stop.
    forgotten: HashSet<PathBuf>,
}

impl Catalog {
    pub fn load() -> Self {
        let mut catalog = Catalog::default();
        catalog.reload();
        catalog
    }

    pub fn path() -> PathBuf {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
        Path::new(&base).join("macwin").join("projects.txt")
    }

    fn stamp_now() -> Option<SystemTime> {
        std::fs::metadata(Self::path()).and_then(|m| m.modified()).ok()
    }

    fn reload(&mut self) {
        self.stamp = Self::stamp_now();
        let text = std::fs::read_to_string(Self::path()).unwrap_or_default();
        let today = today();
        self.projects.clear();
        for p in text.lines().filter_map(Project::parse) {
            // What is pinned is always respected. What was learned, only if it is still a project
            // and has not expired.
            let stale = !p.pinned && (today - p.last_used > FORGET_DAYS || !is_project(&p.dir));
            if !stale && !self.projects.iter().any(|q| q.dir == p.dir) {
                self.projects.push(p);
            }
        }
    }

    /// Reads the file again if somebody has edited it.
    pub fn refresh(&mut self) {
        if Self::stamp_now() != self.stamp {
            self.reload();
        }
    }

    fn save(&mut self) {
        let mut text = String::from(
            "# Projects that macwin can start from the bar, one per line.\n\
             # kept (* or -) | last use | folder | address to open (if empty, the first port) | command\n\
             # The ones that are not kept are forgotten after 30 days without being used.\n",
        );
        for p in &self.projects {
            text.push_str(&p.line());
            text.push('\n');
        }
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, text) {
            crate::log::log(&format!("projects.txt: {e}"));
        }
        self.stamp = Self::stamp_now();
    }

    pub fn get(&self, dir: &Path) -> Option<&Project> {
        self.projects.iter().find(|p| p.dir == dir)
    }

    /// Writes down what is running, the new servers of real projects with their command
    /// and, for those that were already there, today as their date.
    pub fn learn(&mut self, envs: &[Env]) {
        let running: HashSet<&PathBuf> = envs.iter().map(|e| &e.dir).collect();
        self.forgotten.retain(|d| running.contains(d));
        if envs.is_empty() {
            return;
        }
        self.refresh();
        let today = today();
        let mut changed = false;
        for env in envs {
            if self.forgotten.contains(&env.dir) {
                continue;
            }
            if let Some(p) = self.projects.iter_mut().find(|p| p.dir == env.dir) {
                if p.last_used != today {
                    p.last_used = today;
                    changed = true;
                }
                continue;
            }
            // Without `launch` nothing listens on a port, so it is not a server.
            let Some((cwd, cmdline)) = &env.launch else {
                continue;
            };
            if !is_project(&env.dir) {
                continue;
            }
            // The usual command of the folder before the one that was seen, because an agent may
            // have started it with another port or other options.
            let Some(command) = guess_command(cwd).or_else(|| friendly_command(cmdline, cwd)).filter(|c| one_line(c)) else {
                continue;
            };
            let url = guess_url(cwd, &env.dir, &command);
            let mut p = Project::new(false, today, cwd.clone(), url, command);
            // `devenv` decides which project it is (it may not match what we would work out from
            // the working folder).
            p.dir = env.dir.clone();
            p.name = env.name.clone();
            crate::log::log(&format!("environment learned: {} → {}", p.cwd.display(), p.command));
            self.projects.push(p);
            changed = true;
        }
        if changed {
            self.save();
        }
    }

    /// What can be started (what is not running), the pinned ones by name, and then the
    /// recent ones, from the newest to the oldest.
    pub fn idle(&self, envs: &[Env]) -> Vec<Project> {
        let running: HashSet<&PathBuf> = envs.iter().map(|e| &e.dir).collect();
        let mut pinned: Vec<&Project> = self.projects.iter().filter(|p| p.pinned && !running.contains(&p.dir)).collect();
        pinned.sort_by_key(|p| p.name.to_lowercase());
        let mut recent: Vec<&Project> = self.projects.iter().filter(|p| !p.pinned && !running.contains(&p.dir)).collect();
        recent.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.name.cmp(&b.name)));
        pinned.into_iter().chain(recent.into_iter().take(MAX_RECENT)).cloned().collect()
    }

    pub fn set_pinned(&mut self, dir: &Path, on: bool) {
        self.refresh();
        if let Some(p) = self.projects.iter_mut().find(|p| p.dir == dir) {
            p.pinned = on;
            p.last_used = today();
            self.save();
        }
    }

    pub fn remove(&mut self, dir: &Path) {
        self.refresh();
        self.projects.retain(|p| p.dir != dir);
        self.forgotten.insert(dir.to_path_buf());
        self.save();
    }

    /// Adds a folder chosen by hand (pinned). If it was already there, it only gets pinned.
    pub fn add(&mut self, folder: &Path) -> Project {
        self.refresh();
        let dir = devenv::project_dir(folder).unwrap_or_else(|| folder.to_path_buf());
        if let Some(p) = self.projects.iter_mut().find(|p| p.dir == dir) {
            p.pinned = true;
            let p = p.clone();
            self.save();
            return p;
        }
        let command = guess_command(folder).unwrap_or_default();
        let url = guess_url(folder, &dir, &command);
        let p = Project::new(true, today(), folder.to_path_buf(), url, command);
        self.forgotten.remove(&p.dir);
        self.projects.push(p.clone());
        self.save();
        p
    }
}

/// How to start again something that is running, with its saved command or, if it is not
/// in the list (a worktree, a throwaway folder…), with the one that was seen, which is
/// not written down. `None` if there is no way to know.
pub fn again(env: &Env, known: Option<&Project>) -> Option<Project> {
    if let Some(p) = known.filter(|p| !p.command.trim().is_empty() && p.cwd.is_dir()) {
        return Some(p.clone());
    }
    let (cwd, cmdline) = env.launch.as_ref()?;
    let command = friendly_command(cmdline, cwd).filter(|c| one_line(c) && cwd.is_dir())?;
    let mut p = Project::new(false, today(), cwd.clone(), String::new(), command);
    p.dir = env.dir.clone();
    p.name = env.name.clone();
    Some(p)
}

/// Can the command be kept in a line of the file?
fn one_line(command: &str) -> bool {
    !command.trim().is_empty() && !command.contains(['\n', '\r'])
}

// ---------- Which folders are projects ----------

/// Is it the folder of a project of the kind that is started again and again? It
/// exists, it is not throwaway and it is not a Git worktree (there `.git` is a file, and it
/// is a passing copy of the project, not the project).
fn is_project(dir: &Path) -> bool {
    !devenv::disposable(dir) && dir.is_dir() && !dir.join(".git").is_file()
}

// ---------- Dates ----------

/// Today (local time) in days since 1970.
fn today() -> i64 {
    let t = unsafe { GetLocalTime() };
    days_from_civil(t.wYear as i64, t.wMonth as i64, t.wDay as i64)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    // Howard Hinnant, "chrono-compatible low-level date algorithms".
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn format_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn parse_date(text: &str) -> Option<i64> {
    let mut it = text.split('-').map(|n| n.trim().parse::<i64>());
    let (y, m, d) = (it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| days_from_civil(y, m, d))
}

// ---------- From the command line to a readable command ----------

/// Splits a Windows command line into arguments (the rules of `CommandLineToArgvW`,
/// simplified).
fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_arg = false;
    let mut backslashes = 0usize;
    for c in line.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                cur.extend(std::iter::repeat_n('\\', backslashes / 2));
                if backslashes % 2 == 1 {
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                    has_arg = true;
                }
                backslashes = 0;
            }
            c if c.is_whitespace() && !in_quotes => {
                cur.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                if has_arg || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
                has_arg = false;
            }
            c => {
                cur.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                cur.push(c);
            }
        }
    }
    cur.extend(std::iter::repeat_n('\\', backslashes));
    if has_arg || !cur.is_empty() {
        args.push(cur);
    }
    args
}

/// An argument as it would be written in PowerShell.
fn ps_quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg.chars().all(|c| c.is_alphanumeric() || "-_./\\:=@+,%".contains(c))
        && !arg.starts_with('@');
    if plain { arg.to_string() } else { format!("'{}'", arg.replace('\'', "''")) }
}

fn stem(path: &str) -> String {
    Path::new(path).file_stem().map_or_else(|| path.to_string(), |s| s.to_string_lossy().to_lowercase())
}

/// Is `name` (without the extension) in the PATH?
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        ["exe", "cmd", "bat", "ps1"].iter().any(|ext| dir.join(format!("{name}.{ext}")).is_file())
    })
}

/// Node packages that are started with `node <their script>`. The script says which
/// command the user wrote.
fn node_tool(script: &str) -> Option<String> {
    let file = Path::new(script).file_name()?.to_string_lossy().to_lowercase();
    let tool = match file.as_str() {
        "npm-cli.js" => "npm",
        "npx-cli.js" => "npx",
        "pnpm.cjs" | "pnpm.js" | "pnpm.mjs" => "pnpm",
        "pnpx.cjs" | "pnpx.js" => "pnpx",
        "yarn.js" | "yarn.cjs" => "yarn",
        _ => {
            // node_modules\<package>\bin\x.js → npx <package>
            let lower = script.replace('/', "\\").to_lowercase();
            let pos = lower.rfind("\\node_modules\\")?;
            let rest = &script[pos + "\\node_modules\\".len()..];
            let pkg: String = rest.split(['\\', '/']).next()?.to_string();
            return (!pkg.starts_with('.') && !pkg.starts_with('@')).then(|| format!("npx {pkg}"));
        }
    };
    Some(tool.to_string())
}

/// The command that the user wrote, taken from the command line of the root of the
/// environment. For example, `node …\npm-cli.js run dev` → `npm run dev`,
/// `cmd /c "…\composer.bat" dev` → `composer dev`.
pub fn friendly_command(cmdline: &str, cwd: &Path) -> Option<String> {
    let mut args = split_args(cmdline);
    if args.is_empty() {
        return None;
    }
    let mut exe = stem(&args[0]);
    if exe == "cmd" {
        // What goes after /c, without the quotes around it.
        let lower = cmdline.to_lowercase();
        let at = lower.find("/c ")? + 3;
        let mut rest = cmdline[at..].trim();
        if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') && rest[1..rest.len() - 1].contains('"') {
            rest = &rest[1..rest.len() - 1];
        } else if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') && !rest[1..rest.len() - 1].contains(' ') {
            rest = &rest[1..rest.len() - 1];
        }
        args = split_args(rest);
        if args.is_empty() {
            return None;
        }
        exe = stem(&args[0]);
    }
    let mut words: Vec<String> = Vec::new();
    let mut rest = &args[1..];
    match exe.as_str() {
        "node" | "bun" if !rest.is_empty() && !rest[0].starts_with('-') => {
            match node_tool(&rest[0]) {
                Some(tool) => {
                    words.push(tool);
                    rest = &rest[1..];
                }
                None => words.push(exe.clone()),
            }
        }
        "php" if rest.first().is_some_and(|a| a.to_lowercase().ends_with("composer.phar")) => {
            words.push("composer".into());
            rest = &rest[1..];
        }
        _ => {
            if on_path(&exe) {
                words.push(exe.clone());
            } else {
                // It is not in the PATH, so with its full path.
                words.push(format!("& {}", ps_quote(&args[0])));
            }
        }
    }
    let cwd_text = cwd.to_string_lossy().to_lowercase();
    for arg in rest {
        // Paths inside the working folder, relative.
        let lower = arg.to_lowercase();
        let arg = if lower.starts_with(&cwd_text) && lower.len() > cwd_text.len() + 1 {
            arg[cwd_text.len()..].trim_start_matches(['\\', '/']).to_string()
        } else {
            arg.clone()
        };
        words.push(ps_quote(&arg));
    }
    Some(words.join(" "))
}

// ---------- Guessing how a folder is started ----------

/// Does the JSON have `"scripts": { … "name": … }`? Without a parser, which is enough for
/// `package.json` and `composer.json`.
fn has_script(json: &str, name: &str) -> bool {
    let Some(at) = json.find("\"scripts\"") else {
        return false;
    };
    let Some(open) = json[at..].find('{').map(|i| at + i) else {
        return false;
    };
    let mut depth = 0;
    let mut end = json.len();
    for (i, c) in json[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let block = &json[open..end];
    let key = format!("\"{name}\"");
    block.match_indices(&key).any(|(i, _)| block[i + key.len()..].trim_start().starts_with(':'))
}

fn guess_command(folder: &Path) -> Option<String> {
    let read = |name: &str| std::fs::read_to_string(folder.join(name)).ok();
    if read("composer.json").is_some_and(|j| has_script(&j, "dev")) {
        return Some("composer dev".into());
    }
    if let Some(json) = read("package.json") {
        let pm = if folder.join("pnpm-lock.yaml").exists() {
            "pnpm"
        } else if folder.join("yarn.lock").exists() {
            "yarn"
        } else if folder.join("bun.lock").exists() || folder.join("bun.lockb").exists() {
            "bun run"
        } else {
            "npm run"
        };
        if has_script(&json, "dev") {
            return Some(format!("{pm} dev"));
        }
        if has_script(&json, "start") {
            return Some(format!("{pm} start").replace("npm run start", "npm start"));
        }
    }
    if folder.join("artisan").exists() {
        return Some("php artisan serve".into());
    }
    if folder.join("manage.py").exists() {
        return Some("python manage.py runserver".into());
    }
    None
}

/// The address of the app, `APP_URL` of the `.env` if it is local (in Laravel the first
/// port is usually the one of Vite, which is not the site).
fn guess_url(cwd: &Path, dir: &Path, command: &str) -> String {
    for folder in [cwd, dir] {
        let Ok(env) = std::fs::read_to_string(folder.join(".env")) else {
            continue;
        };
        for line in env.lines() {
            let Some(value) = line.trim().strip_prefix("APP_URL=") else {
                continue;
            };
            let value = value.trim().trim_matches(['"', '\'']);
            let host = value.split("://").nth(1).unwrap_or(value).split(['/', ':']).next().unwrap_or("");
            if matches!(host, "localhost" | "127.0.0.1") {
                return value.to_string();
            }
        }
    }
    if command.contains("artisan serve") {
        return "http://127.0.0.1:8000".into();
    }
    String::new()
}

/// Port of an address `http://host:port/…` (80 or 443 if it does not say).
pub fn url_port(url: &str) -> Option<u16> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split('/').next()?;
    match host.rsplit_once(':') {
        Some((_, port)) => port.parse().ok(),
        None => Some(if scheme.eq_ignore_ascii_case("https") { 443 } else { 80 }),
    }
}

// ---------- Starting ----------

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The PowerShell script of the tab. It shows the command, runs it and, if it ends with
/// an error, waits for you to read it.
fn tab_script(p: &Project) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "''"));
    format!(
        "$Host.UI.RawUI.WindowTitle = {title}\n\
         Write-Host {shown} -ForegroundColor DarkGray\n\
         {command}\n\
         $ok = $?; $code = $LASTEXITCODE\n\
         if ($code -eq {closed}) {{ exit 0 }}\n\
         if (-not $ok) {{\n\
             Write-Host ''\n\
             Write-Host {failed} -ForegroundColor Red\n\
             Read-Host {leave} | Out-Null\n\
             exit 1\n\
         }}\n",
        title = quote(&p.name),
        shown = quote(&format!("> {}", p.command)),
        command = p.command,
        closed = devenv::CLOSED_EXIT_CODE as i32,
        failed = quote(t("The project stopped with an error.", "El entorno se ha parado con un error.")),
        leave = quote(t("Press Enter to close this tab", "Pulsa Enter para cerrar esta pestaña")),
    )
}

/// Starts the project in a tab of Windows Terminal (or, if it is not installed, in a
/// PowerShell console).
pub fn start(p: &Project) -> Result<(), String> {
    if p.command.trim().is_empty() {
        return Err("there is no command".into());
    }
    if !p.cwd.is_dir() {
        return Err(format!("{} does not exist", p.cwd.display()));
    }
    let script: Vec<u8> = tab_script(p).encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64(&script);
    let wt = std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join(r"Microsoft\WindowsApps\wt.exe"))
        .filter(|p| p.exists());
    let result = match wt {
        Some(wt) => std::process::Command::new(wt)
            .args(["-w", "macwin", "new-tab", "--title"])
            // wt separates commands with ";".
            .arg(p.name.replace(';', ","))
            .arg("--suppressApplicationTitle")
            .arg("-d")
            .arg(&p.cwd)
            .args(["powershell.exe", "-NoLogo", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
            .arg(&encoded)
            .spawn(),
        None => {
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            std::process::Command::new("powershell.exe")
                .args(["-NoLogo", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
                .arg(&encoded)
                .current_dir(&p.cwd)
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()
        }
    };
    match result {
        Ok(_) => {
            crate::log::log(&format!("environment started: {} → {}", p.cwd.display(), p.command));
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_again_with_the_saved_command_or_the_one_seen() {
        let cwd = std::env::current_dir().unwrap();
        let mut env = Env {
            name: "shop".into(),
            dir: cwd.clone(),
            roots: Vec::new(),
            processes: 1,
            bytes: 0,
            ports: vec![5173],
            launch: Some((cwd.clone(), r#""C:\nodejs\node.exe" "C:\nodejs\node_modules\npm\bin\npm-cli.js" run web"#.into())),
        };
        let saved = Project::new(true, today(), cwd.clone(), String::new(), "composer dev".into());
        assert_eq!(again(&env, Some(&saved)).unwrap().command, "composer dev");
        let blank = Project { command: String::new(), ..saved };
        assert_eq!(again(&env, Some(&blank)).unwrap().command, "npm run web");
        assert_eq!(again(&env, None).unwrap().dir, env.dir);
        env.launch = None;
        assert!(again(&env, None).is_none());
    }

    #[test]
    fn dates_round_trip() {
        let d = parse_date("2026-11-17").unwrap();
        assert_eq!(format_date(d), "2026-11-17");
        assert_eq!(format_date(d + 15), "2026-12-02");
        assert_eq!(parse_date("2024-03-01").unwrap() - parse_date("2024-02-28").unwrap(), 2);
    }

    #[test]
    fn line_round_trip() {
        let line = r"* | 2026-11-17 | C:\code\shop | http://localhost:8000 | composer dev | more";
        let p = Project::parse(line).unwrap();
        assert!(p.pinned);
        assert_eq!(p.url, "http://localhost:8000");
        assert_eq!(p.command, "composer dev | more");
        assert_eq!(p.line(), line);
        assert!(Project::parse("# a comment").is_none());
    }

    #[test]
    fn disposable_folders() {
        for dir in [
            r"C:\Users\ana\AppData\Local\Temp\agent\aa8a\5ae5\scratchpad",
            r"C:\Users\ana\.agent\scratch\2026-11-17-some-app",
            r"C:\Users\ana\.agent\worktrees\shop\new-cart",
            r"C:\Temp\test",
            r"C:\code\app\node_modules\vite",
        ] {
            assert!(devenv::disposable(Path::new(dir)), "{dir}");
        }
        for dir in [r"C:\wamp64\www\shop", r"C:\code\projects\blog", r"D:\template\web"] {
            assert!(!devenv::disposable(Path::new(dir)), "{dir}");
        }
        assert!(!is_project(Path::new(r"C:\not\there\macwin")));
    }

    #[test]
    fn args() {
        assert_eq!(split_args(r#""C:\Program Files\nodejs\node.exe" "a b" c"#), vec![
            r"C:\Program Files\nodejs\node.exe",
            "a b",
            "c"
        ]);
        assert_eq!(split_args(r#"a "" b"#), vec!["a", "", "b"]);
    }

    #[test]
    fn friendly() {
        let cwd = Path::new(r"C:\code\app");
        assert_eq!(
            friendly_command(
                r#""C:\Program Files\nodejs\node.exe" "C:\Program Files\nodejs\node_modules\npm\bin\npm-cli.js" run dev"#,
                cwd
            )
            .unwrap(),
            "npm run dev"
        );
        assert_eq!(
            friendly_command(r#"C:\WINDOWS\system32\cmd.exe /c ""C:\ProgramData\ComposerSetup\bin\composer.bat" dev""#, cwd)
                .unwrap(),
            "composer dev"
        );
        assert_eq!(
            friendly_command(r#"node C:\code\app\node_modules\vite\bin\vite.js --port 3000"#, cwd).unwrap(),
            "npx vite --port 3000"
        );
        assert_eq!(friendly_command(r#"node C:\code\app\scripts\dev.mjs"#, cwd).unwrap(), r"node scripts\dev.mjs");
        assert_eq!(
            friendly_command(r#"php C:\ProgramData\ComposerSetup\bin\composer.phar dev"#, cwd).unwrap(),
            "composer dev"
        );
        assert!(friendly_command(r#"C:\nope\php.exe artisan serve"#, cwd).unwrap().ends_with("artisan serve"));
    }

    #[test]
    fn scripts() {
        let json = r#"{ "name": "x", "scripts": { "build": "vite build", "dev" : "vite" }, "dev": 1 }"#;
        assert!(has_script(json, "dev"));
        assert!(!has_script(json, "start"));
        assert!(!has_script(r#"{ "scripts": { "build": "x" }, "dev": 1 }"#, "dev"));
    }

    #[test]
    fn ports() {
        assert_eq!(url_port("http://localhost:8000"), Some(8000));
        assert_eq!(url_port("http://shop.test/"), Some(80));
        assert_eq!(url_port("https://localhost"), Some(443));
    }

    #[test]
    fn encodes() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }
}
