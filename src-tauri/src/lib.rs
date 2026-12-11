mod sync;

use serde::Serialize;
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

const GATEWAY_ORG_FALLBACK: &str = "00000000-0000-4000-8000-000000000001";
const MSIX: [&str; 2] = ["Claude_pzs8sxrjxfjjc", "AnthropicPBC.Claude_fnn82j28hfe8t"];

// ---------- paths (macOS, Windows, Linux) ----------

fn env_path(k: &str) -> Option<PathBuf> {
    env::var_os(k).map(PathBuf::from)
}

/// The candidate Claude used most recently (newest config.json), else the first that exists.
/// A Store (MSIX) install may leave both the plain and the package folder behind.
fn pick(cands: Vec<PathBuf>) -> PathBuf {
    let used = |p: &PathBuf| fs::metadata(p.join("config.json")).and_then(|m| m.modified()).ok();
    cands.iter().filter(|p| used(p).is_some()).max_by_key(|p| used(p)).cloned()
        .or_else(|| cands.iter().find(|p| p.exists()).cloned())
        .unwrap_or_else(|| cands[0].clone())
}

/// Standard (subscription) Claude desktop data folder.
fn subscription_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        let mut c = vec![env_path("APPDATA").unwrap_or_default().join("Claude")];
        if let Some(l) = env_path("LOCALAPPDATA") {
            // MSIX install keeps data inside the package folder
            c.extend(MSIX.iter().map(|p| l.join(format!(r"Packages\{p}\LocalCache\Roaming\Claude"))));
        }
        pick(c)
    } else if cfg!(target_os = "macos") {
        env_path("HOME").unwrap_or_default().join("Library/Application Support/Claude")
    } else {
        env_path("HOME").unwrap_or_default().join(".config/Claude")
    }
}

/// Gateway (third-party) Claude desktop data folder.
fn gateway_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        let l = env_path("LOCALAPPDATA").unwrap_or_default();
        let mut c = vec![l.join("Claude-3p")];
        c.extend(MSIX.iter().map(|p| l.join(format!(r"Packages\{p}\LocalCache\Local\Claude-3p"))));
        pick(c)
    } else if cfg!(target_os = "macos") {
        env_path("HOME").unwrap_or_default().join("Library/Application Support/Claude-3p")
    } else {
        env_path("HOME").unwrap_or_default().join(".config/Claude-3p")
    }
}

fn read_json(p: &Path) -> Map<String, Value> {
    fs::read(p)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .and_then(|v: Value| v.as_object().cloned())
        .unwrap_or_default()
}

fn str_key(m: &Map<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(Value::as_str).map(str::to_owned)
}

fn count(dir: &Path) -> usize {
    sync::session_names(dir).map(|v| v.len()).unwrap_or(0)
}

/// Org folder with the most sessions, preferring one under `account`.
fn busiest_org(root: &Path, account: Option<&str>) -> Option<PathBuf> {
    sync::org_dirs(root)
        .into_iter()
        .filter(|p| !p.to_string_lossy().contains(".pre-symlink"))
        .max_by_key(|p| {
            let in_acct = account.is_some_and(|a| p.parent().is_some_and(|q| q.ends_with(a)));
            (in_acct, count(p))
        })
}

/// Session folder of the account the subscription app last signed in with.
fn subscription_sessions() -> Result<PathBuf, String> {
    let dir = subscription_dir();
    let root = dir.join("claude-code-sessions");
    let cfg = read_json(&dir.join("config.json"));
    if let (Some(a), Some(o)) = (str_key(&cfg, "lastKnownAccountUuid"), str_key(&cfg, "lastActiveOrgUuid")) {
        let p = root.join(a).join(o);
        if p.is_dir() {
            return fs::canonicalize(&p).map_err(|e| e.to_string());
        }
    }
    busiest_org(&root, None)
        .ok_or_else(|| format!("Tidak ada folder sesi subscription di {}", root.display()))
}

fn gateway_sessions() -> Result<PathBuf, String> {
    let dir = gateway_dir();
    let root = dir.join("claude-code-sessions");
    let cfg = read_json(&dir.join("config.json"));
    let acct = str_key(&cfg, "lastKnownAccountUuid");
    if let Some(a) = &acct {
        let p = root.join(a).join(GATEWAY_ORG_FALLBACK);
        if p.is_dir() && !p.is_symlink() {
            return Ok(p);
        }
    }
    busiest_org(&root, acct.as_deref()).ok_or_else(|| {
        "Folder sesi gateway belum ada. Buka Claude di mode gateway dan buat satu sesi Code dulu.".into()
    })
}

fn mode_file() -> PathBuf {
    gateway_dir().join("claude_desktop_config.json")
}

fn current_mode() -> Option<String> {
    str_key(&read_json(&mode_file()), "deploymentMode")
}

fn config_lib() -> PathBuf {
    gateway_dir().join("configLibrary")
}

/// The config Claude applies in gateway mode (`configLibrary/<appliedId>.json`), if any.
fn applied_config() -> Option<(PathBuf, Map<String, Value>)> {
    let id = str_key(&read_json(&config_lib().join("_meta.json")), "appliedId")?;
    let p = config_lib().join(format!("{id}.json"));
    let cfg = read_json(&p);
    Some((p, cfg))
}

/// Clearing the config in Claude's setup window leaves `{}` behind, which can't run gateway mode.
fn gateway_configured() -> bool {
    applied_config().is_some_and(|(_, c)| c.contains_key("inferenceProvider"))
}

fn write_json_atomic(p: &Path, v: &Map<String, Value>) -> Result<(), String> {
    let tmp = p.with_extension("json.cms-tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(v).unwrap()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)); // may hold the API key
    }
    fs::rename(&tmp, p).map_err(|e| e.to_string())
}

/// 36-char lowercase hex id, the shape Claude expects (`/^[a-f0-9-]{36}$/`).
fn new_config_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    let h = |n: u64| RandomState::new().hash_one(n);
    let x = format!("{:016x}{:016x}", h(1), h(2));
    format!("{}-{}-4{}-a{}-{}", &x[0..8], &x[8..12], &x[13..16], &x[17..20], &x[20..32])
}

/// Same record Claude's setup window writes for a gateway with a static key.
/// An empty `api_key` keeps the key already saved.
fn save_gateway(url: &str, api_key: &str) -> Result<(), String> {
    let url = url.trim().trim_end_matches('/');
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("URL harus diawali https:// atau http://".into());
    }
    let (path, mut cfg) = match applied_config() {
        Some(x) => x,
        None => {
            let id = new_config_id();
            fs::create_dir_all(config_lib()).map_err(|e| e.to_string())?;
            let meta: Map<String, Value> = serde_json::from_value(serde_json::json!({
                "appliedId": id, "entries": [{"id": id, "name": "Default"}]
            })).unwrap();
            write_json_atomic(&config_lib().join("_meta.json"), &meta)?;
            (config_lib().join(format!("{id}.json")), Map::new())
        }
    };
    let key = api_key.trim();
    if key.is_empty() && !cfg.contains_key("inferenceGatewayApiKey") {
        return Err("API key wajib diisi".into());
    }
    cfg.insert("inferenceProvider".into(), "gateway".into());
    cfg.insert("inferenceGatewayBaseUrl".into(), url.into());
    cfg.insert("inferenceCredentialKind".into(), "static".into());
    cfg.insert("inferenceGatewayAuthScheme".into(), "bearer".into());
    if !key.is_empty() {
        cfg.insert("inferenceGatewayApiKey".into(), key.into()); // Claude encrypts it on its next save
    }
    write_json_atomic(&path, &cfg)?;
    // Unset mode + a usable config makes Claude boot straight into gateway mode.
    // Pin subscription so the switch happens only from the "Pindah ke Gateway" button.
    if current_mode().is_none() {
        write_mode("1p")?;
    }
    Ok(())
}

fn write_mode(mode: &str) -> Result<(), String> {
    let p = mode_file();
    let mut cfg = read_json(&p);
    cfg.insert("deploymentMode".into(), Value::String(mode.into()));
    fs::create_dir_all(gateway_dir()).map_err(|e| e.to_string())?;
    write_json_atomic(&p, &cfg)
}

/// Help → Troubleshooting → Enable Developer Mode writes this file in each data folder.
fn dev_settings(dir: &Path) -> PathBuf {
    dir.join("developer_settings.json")
}

fn dev_mode() -> bool {
    [subscription_dir(), gateway_dir()]
        .iter()
        .all(|d| read_json(&dev_settings(d)).get("allowDevTools").and_then(Value::as_bool) == Some(true))
}

fn set_dev_mode_in(dir: &Path, on: bool) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dev_settings(dir);
    let mut cfg = read_json(&p);
    cfg.insert("allowDevTools".into(), Value::Bool(on));
    write_json_atomic(&p, &cfg)
}

// ---------- Claude desktop process control ----------

fn sh(cmd: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    let out = c.output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

const MAC_BUNDLE: &str = "com.anthropic.claudefordesktop";
// The desktop app only: on Windows the Claude Code CLI is also claude.exe.
const WIN_FILTER: &str = "Get-Process claude -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*AnthropicClaude*' -or $_.Path -like '*WindowsApps*Claude*' }";

fn claude_running() -> bool {
    if cfg!(target_os = "windows") {
        sh("powershell", &["-NoProfile", "-Command", &format!("({WIN_FILTER}).Count")])
            .is_some_and(|s| s.trim().parse::<u32>().unwrap_or(0) > 0)
    } else if cfg!(target_os = "macos") {
        sh("osascript", &["-e", &format!("application id \"{MAC_BUNDLE}\" is running")]).is_some_and(|s| s.trim() == "true")
    } else {
        sh("pgrep", &["-x", "claude-desktop"]).is_some_and(|s| !s.trim().is_empty())
    }
}

fn wait_closed(secs: u64) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        if !claude_running() {
            thread::sleep(Duration::from_millis(800)); // let it finish flushing files
            return true;
        }
        thread::sleep(Duration::from_millis(500));
    }
    false
}

/// Ask Claude to quit normally. On Windows a Claude sitting only in the tray ignores
/// that, so after 10 s it is force-closed (its session files are saved as it goes).
fn quit_claude() -> Result<(), String> {
    if !claude_running() {
        return Ok(());
    }
    if cfg!(target_os = "windows") {
        let ps = |cmd: &str| sh("powershell", &["-NoProfile", "-Command", &format!("{WIN_FILTER} | ForEach-Object {{ {cmd} }}")]);
        ps("$_.CloseMainWindow() | Out-Null; taskkill /PID $_.Id | Out-Null");
        if wait_closed(10) {
            return Ok(());
        }
        ps("Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue");
        if wait_closed(10) {
            return Ok(());
        }
    } else {
        if cfg!(target_os = "macos") {
            sh("osascript", &["-e", &format!("tell application id \"{MAC_BUNDLE}\" to quit")]);
        } else {
            sh("pkill", &["-TERM", "-x", "claude-desktop"]);
        }
        if wait_closed(30) {
            return Ok(());
        }
    }
    Err("Claude belum tertutup. Tutup Claude secara manual (juga dari tray/menu bar), lalu coba lagi.".into())
}

fn launch_claude() -> Result<(), String> {
    let ok = if cfg!(target_os = "windows") {
        let squirrel = env_path("LOCALAPPDATA").unwrap_or_default().join(r"AnthropicClaude\claude.exe");
        if squirrel.exists() {
            Command::new(squirrel).spawn().is_ok()
        } else {
            Command::new("cmd").args(["/C", "start", "", "claude://"]).spawn().is_ok()
        }
    } else if cfg!(target_os = "macos") {
        Command::new("open").args(["-b", MAC_BUNDLE]).status().is_ok_and(|s| s.success())
    } else {
        Command::new("claude-desktop").spawn().is_ok()
    };
    if ok { Ok(()) } else { Err("Gagal membuka Claude. Buka secara manual.".into()) }
}

// ---------- commands ----------

#[derive(Serialize)]
struct Side {
    path: Option<String>,
    sessions: usize,
    error: Option<String>,
}

fn side(r: Result<PathBuf, String>) -> Side {
    match r {
        Ok(p) => Side { sessions: count(&p), path: Some(p.display().to_string()), error: None },
        Err(e) => Side { path: None, sessions: 0, error: Some(e) },
    }
}

#[derive(Serialize)]
struct Status {
    mode: Option<String>,
    claude_running: bool,
    gateway_configured: bool,
    gateway_url: Option<String>,
    gateway_has_key: bool,
    dev_mode: bool,
    subscription: Side,
    gateway: Side,
}

#[tauri::command]
fn status() -> Status {
    Status {
        mode: current_mode(),
        claude_running: claude_running(),
        gateway_configured: gateway_configured(),
        gateway_url: applied_config().and_then(|(_, c)| str_key(&c, "inferenceGatewayBaseUrl")),
        gateway_has_key: applied_config().is_some_and(|(_, c)| c.contains_key("inferenceGatewayApiKey")),
        dev_mode: dev_mode(),
        subscription: side(subscription_sessions()),
        gateway: side(gateway_sessions()),
    }
}

fn do_sync(dry_run: bool) -> Result<sync::Report, String> {
    let sub = subscription_sessions()?;
    let gw = gateway_sessions()?;
    let other = sync::other_account_sessions(&subscription_dir().join("claude-code-sessions"), &sub);
    sync::sync(&sub, &gw, &other, dry_run).map_err(|e| e.to_string())
}

#[tauri::command]
async fn sync_now(dry_run: bool) -> Result<sync::Report, String> {
    if !dry_run && claude_running() {
        return Err("Tutup Claude dulu, atau pakai tombol pindah mode (otomatis menutup Claude).".into());
    }
    do_sync(dry_run)
}

/// Quit Claude, sync sessions, set the mode, reopen Claude. `step` reports progress.
fn do_switch(target: &str, step: &dyn Fn(&str)) -> Result<sync::Report, String> {
    if target != "1p" && target != "3p" {
        return Err("Mode tidak dikenal".into());
    }
    if target == "3p" && !gateway_configured() {
        return Err("Gateway belum dikonfigurasi. Isi URL dan API key dulu (ikon gear, atau perintah set-gateway).".into());
    }
    step("Menutup Claude…");
    quit_claude()?;
    step("Menyinkronkan riwayat chat…");
    let report = do_sync(false)?;
    write_mode(target)?;
    step("Membuka Claude…");
    launch_claude()?;
    let start = Instant::now();
    while !claude_running() && start.elapsed() < Duration::from_secs(30) {
        thread::sleep(Duration::from_millis(500));
    }
    Ok(report)
}

#[tauri::command]
async fn switch_mode(app: tauri::AppHandle, target: String) -> Result<sync::Report, String> {
    use tauri::Emitter;
    do_switch(&target, &|s| {
        let _ = app.emit("progress", s);
    })
}

fn set_dev_mode_all(enabled: bool) -> Result<(), String> {
    set_dev_mode_in(&subscription_dir(), enabled)?;
    set_dev_mode_in(&gateway_dir(), enabled)
}

#[tauri::command]
async fn set_gateway(url: String, api_key: String) -> Result<(), String> {
    save_gateway(&url, &api_key)
}

/// Takes effect the next time Claude starts.
#[tauri::command]
async fn set_dev_mode(enabled: bool) -> Result<(), String> {
    set_dev_mode_all(enabled)
}

#[derive(Serialize)]
struct UpdateInfo {
    version: String,
    current: String,
}

/// Looks at latest.json on the newest GitHub release.
#[tauri::command]
async fn check_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    Ok(update.map(|u| UpdateInfo { version: u.version.clone(), current: u.current_version.clone() }))
}

/// Downloads the signed update, installs it, and restarts the app.
#[tauri::command]
async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Emitter;
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?
        .ok_or("Sudah versi terbaru")?;
    let _ = app.emit("progress", format!("Mengunduh v{}…", update.version));
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    let _ = app.emit("progress", "Membuka ulang aplikasi…");
    app.restart();
}

// ---------- command line (for scripted setup, no window) ----------

const USAGE: &str = "Pemakaian:
  claude-mode-switcher status
  claude-mode-switcher set-gateway --url <URL> --key <API_KEY>
  claude-mode-switcher dev-mode on|off
  claude-mode-switcher switch gateway|subscription
  claude-mode-switcher sync [--dry-run]
Tanpa argumen: membuka jendela aplikasi.";

/// A GUI-subsystem exe has no console on Windows; borrow the parent's so output shows.
#[cfg(windows)]
fn attach_console() {
    unsafe extern "system" {
        fn GetStdHandle(n: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
    }
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE) == 0 {
            AttachConsole(u32::MAX); // ATTACH_PARENT_PROCESS
        }
    }
}
#[cfg(not(windows))]
fn attach_console() {}

fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string_pretty(v).unwrap()
}

fn cli_run(args: &[String]) -> Result<String, String> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let arg1 = args.get(1).map(String::as_str);
    match args[0].as_str() {
        "status" => Ok(json(&status())),
        "set-gateway" => {
            let url = flag("--url").ok_or(format!("--url wajib diisi\n{USAGE}"))?;
            save_gateway(&url, &flag("--key").unwrap_or_default())?;
            Ok("Konfigurasi gateway tersimpan.".into())
        }
        "dev-mode" => {
            let on = match arg1 {
                Some("on") => true,
                Some("off") => false,
                _ => return Err(USAGE.into()),
            };
            set_dev_mode_all(on)?;
            Ok(format!("Developer mode {}. Berlaku setelah Claude dibuka ulang.", if on { "aktif" } else { "mati" }))
        }
        "switch" => {
            let target = match arg1 {
                Some("gateway" | "3p") => "3p",
                Some("subscription" | "1p") => "1p",
                _ => return Err(USAGE.into()),
            };
            do_switch(target, &|s| println!("{s}")).map(|r| json(&r))
        }
        "sync" => {
            let dry = args.iter().any(|a| a == "--dry-run");
            if !dry && claude_running() {
                return Err("Tutup Claude dulu, atau pakai perintah switch (otomatis menutup Claude).".into());
            }
            do_sync(dry).map(|r| json(&r))
        }
        "help" | "--help" | "-h" => Ok(USAGE.into()),
        other => Err(format!("Perintah tidak dikenal: {other}\n{USAGE}")),
    }
}

/// Runs a command-line request and returns its exit code, or None to open the window.
pub fn cli() -> Option<i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    let first = args.first()?;
    // Launchers may pass their own flags (e.g. macOS -psn_…); those open the window.
    if first.starts_with('-') && !matches!(first.as_str(), "-h" | "--help") {
        return None;
    }
    attach_console();
    match cli_run(&args) {
        Ok(out) => {
            println!("{out}");
            Some(0)
        }
        Err(e) => {
            eprintln!("Error: {e}");
            Some(1)
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![status, sync_now, switch_mode, set_gateway, set_dev_mode, check_update, install_update])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod real_data {
    /// Dry run against this machine's real folders: `cargo test -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dry_run_on_this_machine() {
        let s = super::status();
        println!("mode={:?} running={} gateway_configured={}", s.mode, s.claude_running, s.gateway_configured);
        println!("sub={:?} ({})\ngw={:?} ({})", s.subscription.path, s.subscription.sessions, s.gateway.path, s.gateway.sessions);
        println!("{:?}", super::do_sync(true));
        println!("new id: {}", super::new_config_id());
    }
}
