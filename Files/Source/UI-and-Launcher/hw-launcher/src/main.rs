//! Horizon Walker PS: desktop launcher with the embedded local server (`HorizonWalkerPS.exe`).
//! `--headless` runs the same server without a window, for automated tests.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod archive;
mod checks;
mod config;
mod desktop;
mod hwmi;
mod i18n;
mod logging;
mod mod_zip;
mod mods;
mod news;
mod pipe_diag;
mod process;
mod release;
mod report;
mod safe_mode;
mod saves;
mod tray;
mod update;

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use axum::Router;
use hw_server::{AppState, SharedState};
use hw_vfs::AssetVfs;
use mimalloc::MiMalloc;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{IconExtWindows, WindowExtWindows};
use tao::window::{Fullscreen, Icon};

use crate::api::LauncherState;
use crate::pipe_diag::{spawn_pipe_listener, DiagLogBuffer};
use crate::tray::{Tray, Wish};

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[derive(Default)]
struct Args {
    headless: bool,
    verify_package: bool,
    upgrade_from: Option<PathBuf>,
    to: Option<PathBuf>,
    offline: bool,
    safe_mode: bool,
    restarting: bool,
    port: Option<u16>,
    db: Option<PathBuf>,
    pak: Option<PathBuf>,
}

impl Args {
    fn parse(mut raw: impl Iterator<Item = String>) -> Result<Self> {
        let mut out = Self::default();
        while let Some(name) = raw.next() {
            let mut value = || raw.next().with_context(|| format!("{name} 后面缺少内容"));
            match name.as_str() {
                "--headless" => out.headless = true,
                "--verify-package" => out.verify_package = true,
                "--upgrade-from" => out.upgrade_from = Some(value()?.into()),
                "--to" => out.to = Some(value()?.into()),
                "--offline" => out.offline = true,
                "--safe-mode" => out.safe_mode = true,
                "--restarting" => out.restarting = true,
                "--port" => out.port = Some(value()?.parse().context("--port 必须是端口号")?),
                "--db" => out.db = Some(value()?.into()),
                "--pak" => out.pak = Some(value()?.into()),
                other => bail!("不认识的参数：{other}"),
            }
        }
        Ok(out)
    }

    fn restart_command(&self) -> Result<std::process::Command> {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.arg("--restarting");
        if self.offline {
            command.arg("--offline");
        }
        if !self.safe_mode {
            command.arg("--safe-mode");
        }
        if let Some(port) = self.port {
            command.arg("--port").arg(port.to_string());
        }
        if let Some(path) = &self.db {
            command.arg("--db").arg(path);
        }
        if let Some(path) = &self.pak {
            command.arg("--pak").arg(path);
        }
        Ok(command)
    }
}

fn main() {
    let headless = std::env::args().any(|a| a == "--headless");
    if let Err(e) = run() {
        tracing::error!("{e:#}");
        if headless {
            eprintln!("{e:#}");
        } else {
            desktop::show_error(&format!("{e:#}"));
        }
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = Args::parse(std::env::args().skip(1))?;
    let headless = args.headless;
    let exe_dir = std::env::current_exe()?.parent().unwrap_or(Path::new(".")).to_path_buf();
    if release::prepare(&args, &exe_dir)? {
        return Ok(());
    }
    let home = home_dir(&exe_dir);
    let data_dir = home.join("data");
    fs::create_dir_all(&data_dir)
        .with_context(|| format!("无法创建数据目录 {}。请把程序放到有写入权限的文件夹", data_dir.display()))?;
    let db_path = args.db.unwrap_or_else(|| data_dir.join("local_save.db"));

    let instance = desktop::instance_name(&db_path);
    let mut acquired = desktop::SaveLock::acquire(&db_path)?;
    if args.restarting {
        let deadline = Instant::now() + Duration::from_secs(8);
        while acquired.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(80));
            acquired = desktop::SaveLock::acquire(&db_path)?;
        }
    }
    let Some(_lock) = acquired else {
        if !headless && desktop::show_open_window(&instance) {
            return Ok(());
        }
        bail!("启动器已经在运行了，请切换到已打开的窗口");
    };
    init_logging(&data_dir.join("logs"));
    log_crashes();

    let (mut cfg, cfg_notice) = config::load_config(&data_dir.join("launcher_config.json"));
    desktop::set_english(cfg.is_english());
    cfg.find_game();
    safe_mode::Session::discard_previous(&data_dir, &instance);
    if !args.safe_mode {
        mod_zip::recover(&home)?;
        if !process::game_running(&cfg).unwrap_or(true) {
            if let Err(e) = hwmi::ensure_builtin_runtime(&home, cfg.hwmi_require_admin) {
                tracing::warn!("hwmi builtin sync: {e:#}");
            }
        }
    }
    let patch_notice = process::recover_on_start(&home, &cfg);
    let (store, safe, save_notice, backup_notice) = if args.safe_mode {
        let (session, store) = safe_mode::Session::start(&data_dir, &instance, &db_path)?;
        (store, Some(Arc::new(session)), None, None)
    } else {
        let (store, notice) = saves::open_or_recover(&db_path, |question| !headless && desktop::ask_yes_no(question))?;
        let backup = saves::backup_on_start(&store).err().map(|e| format!("自动备份没有成功，游戏仍可继续：{e:#}"));
        (store, None, notice, backup)
    };
    let notices: Vec<String> = [cfg_notice, patch_notice, save_notice, backup_notice].into_iter().flatten().collect();
    for n in &notices {
        tracing::warn!("{n}");
    }

    let pak = args.pak.or_else(|| find_assets_pak(&home));
    let patch_dir = home.join("assets_patch");

    // Bound once and kept, so no other program can take the port in between.
    let listener = bind_listener(args.port.unwrap_or(cfg.port))?;
    let bound = listener.local_addr()?;
    let port = bound.port();
    let mut server_state = AppState::new(
        store,
        AssetVfs::open(pak.as_deref(), Some(&patch_dir))?,
        format!("http://127.0.0.1:{port}"),
        process::game_dir(&cfg).ok(),
    );
    server_state.event_pages = Some(home.join("event_pages"));
    let server_state: SharedState = Arc::new(server_state);
    server_state.set_ex_rate(cfg.ex_rate);
    let diag = DiagLogBuffer::default();
    spawn_pipe_listener(diag.clone());
    let state = LauncherState {
        mods: Arc::new(mods::Mods::new(&home)),
        safe,
        home,
        data_dir,
        active_port: port,
        server_state,
        cfg: Arc::new(Mutex::new(cfg)),
        diag,
        notices: Arc::new(notices),
        launch: Arc::default(),
        busy: Arc::default(),
        live_edit: Arc::default(),
        news: Arc::default(),
        update: Arc::default(),
        offline: args.offline,
        window: api::WindowControl::default(),
    };
    if args.safe_mode {
        // Never serve a partially settled snapshot.
        mods::apply(&state).context("无法准备安全模式存档副本，原存档未改动")?;
    } else if headless {
        // Whoever starts it like this waits for an answer anyway.
        mods::apply(&state).unwrap_or_else(|e| tracing::warn!("{e:#}"));
    } else {
        mods::start(&state)?;
    }
    let app = api::router(state.clone(), bound);
    tracing::info!("listening on http://127.0.0.1:{port}");

    if headless {
        return serve(listener, app);
    }
    std::thread::Builder::new().name("hw-embedded-server".into()).spawn(move || {
        if let Err(e) = serve(listener, app) {
            tracing::error!("embedded server stopped: {e:#}");
            desktop::show_error(&format!("本地服务端已停止，请重新打开启动器。存档不受影响。\n\n{e:#}"));
        }
    })?;
    open_window(state, &instance)
}

fn serve(listener: TcpListener, app: Router) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        axum::serve(tokio::net::TcpListener::from_std(listener)?, app).await?;
        Ok(())
    })
}

/// Prefers the configured port and falls back to any free one; the patch is told the real port.
fn bind_listener(preferred: u16) -> Result<TcpListener> {
    let listener = TcpListener::bind(("127.0.0.1", preferred)).or_else(|e| {
        tracing::warn!("port {preferred} unavailable ({e}), using a free one");
        TcpListener::bind(("127.0.0.1", 0))
    });
    let listener = listener.context("无法启动本地服务端，请检查安全软件是否拦截了本程序")?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Everything but the program lives in `Files\Runtime`; without that folder it is looked for beside the program.
fn home_dir(exe_dir: &Path) -> PathBuf {
    let tidy = exe_dir.join("Files").join("Runtime");
    if tidy.is_dir() {
        tidy
    } else {
        exe_dir.to_path_buf()
    }
}

fn find_assets_pak(home: &Path) -> Option<PathBuf> {
    Some(home.join("assets.pak")).filter(|p| p.is_file())
}

/// A crash of the launcher itself would leave no trace without a console.
fn log_crashes() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |crash| {
        tracing::error!("crash: {crash}");
        before(crash);
    }));
}

/// Keep the current and previous log segments, including across restarts.
fn init_logging(dir: &Path) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "HorizonWalkerPS=info,hw_server=info,hw_mods=info,hw_core=warn".into());
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    let path = dir.join("launcher.log");
    match logging::SessionLog::open(dir) {
        Ok(file) => builder.with_writer(Mutex::new(file)).init(),
        Err(e) => {
            builder.with_writer(std::io::stderr).init();
            tracing::warn!("cannot write {}: {e}", path.display());
        }
    }
}

const MIN_SIZE: LogicalSize<f64> = LogicalSize::new(760.0, 520.0);

/// The size with the frame of Windows, see `open_window`. Smaller than the screen, so the start button is never outside of it.
fn first_size(screen: Option<LogicalSize<f64>>) -> LogicalSize<f64> {
    let fit = |wanted: f64, least: f64, room: f64| wanted.min(room * 0.9).max(least);
    match screen {
        Some(s) => LogicalSize::new(fit(1200.0, MIN_SIZE.width, s.width), fit(675.0, MIN_SIZE.height, s.height)),
        None => LogicalSize::new(1200.0, 675.0),
    }
}

/// How long the page may take for its first sign of life, and for its answer when the window shall close.
const PAGE_WAIT: Duration = Duration::from_secs(8);
const ANSWER_WAIT: Duration = Duration::from_secs(3);

fn open_window(state: LauncherState, instance: &str) -> Result<()> {
    wry::webview_version().ok().context(
        "电脑缺少 WebView2 组件，无法显示窗口。\n请到微软官网下载安装：https://go.microsoft.com/fwlink/p/?LinkId=2124703",
    )?;
    let event_loop = EventLoopBuilder::<WindowCommand>::with_user_event().build();
    let screen = event_loop.primary_monitor();
    let room = screen.as_ref().map(|m| m.size().to_logical::<f64>(m.scale_factor()));
    let size = first_size(room);
    let mut builder = tao::window::WindowBuilder::new();
    if let Some(m) = &screen {
        let (all, own) = (m.size(), size.to_physical::<u32>(m.scale_factor()));
        let middle = |all: u32, own: u32| (all.saturating_sub(own) / 2) as i32;
        let (x, y) = (middle(all.width, own.width), middle(all.height, own.height));
        builder = builder.with_position(PhysicalPosition::new(m.position().x + x, m.position().y + y));
    }
    let window = builder
        .with_title(desktop::WINDOW_TITLE)
        .with_inner_size(size)
        .with_min_inner_size(MIN_SIZE)
        .with_decorations(false)
        // Windows makes no smaller window out of it then, such as with Win+Left.
        .with_resizable(false)
        .with_maximizable(false)
        // Shown once it fills the screen, so that no small window flashes up.
        .with_visible(false)
        // The first icon of the exe, see build.rs. Without it Windows shows its own.
        .with_window_icon(Icon::from_resource(1, None).ok())
        .build(&event_loop)?;
    window.set_fullscreen(Some(Fullscreen::Borderless(screen)));
    window.set_visible(true);

    let mut web_context = wry::WebContext::new(Some(state.home.join("WebView2")));
    let proxy = event_loop.create_proxy();
    let from_api = proxy.clone();
    state.window.bind(move |restore| {
        let _ = from_api.send_event(if restore { WindowCommand::Open } else { WindowCommand::Minimize });
    });
    let from_page = proxy.clone();
    let webview = wry::WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(format!("http://127.0.0.1:{}/", state.active_port))
        .with_ipc_handler(move |request| {
            if let Some(command) = WindowCommand::parse(request.body()) {
                let _ = from_page.send_event(command);
            }
        })
        .build(&window)
        .context("无法创建启动器窗口")?;
    let tray = Tray::new(window.hwnd(), instance, move |wish| {
        let _ = proxy.send_event(match wish {
            Wish::Open => WindowCommand::Open,
            Wish::Exit => WindowCommand::AskToExit,
            Wish::Fill => WindowCommand::Fill,
        });
    });

    // The page has the buttons of the window and asks before it closes. When it does not appear, Windows has to provide a
    // title bar, and when it does not answer, we ask ourselves.
    let mut page_due = Some(Instant::now() + PAGE_WAIT);
    let mut answer_due = None;
    let mut has_page = false;
    let mut with_taskbar = false;
    event_loop.run(move |event, _, control_flow| {
        let is_over = |due: &mut Option<Instant>| due.take_if(|due| Instant::now() >= *due).is_some();
        if is_over(&mut page_due) {
            window.set_fullscreen(None);
            window.set_decorations(true);
            window.set_resizable(true);
            window.set_maximizable(true);
        }
        let exit = || -> ! {
            if let Some(session) = &state.safe {
                session.finish();
            }
            tray.hide();
            std::process::exit(0);
        };
        let mut ask_page = None;
        let mut leave = is_over(&mut answer_due);
        // Only while the page is the frame. Until it appears nothing has changed the window yet.
        let fill = |with_taskbar| {
            if has_page {
                desktop::fill_screen(window.hwnd(), with_taskbar);
            }
        };
        let open = || {
            tray.hide();
            if let Err(e) = webview.set_visible(true) {
                tracing::warn!("cannot show the page again: {e}");
            }
            window.set_visible(true);
            window.set_minimized(false);
            desktop::bring_to_front(window.hwnd());
        };
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => ask_page = Some(false),
            Event::WindowEvent {
                event:
                    WindowEvent::Resized(_)
                    | WindowEvent::Moved(_)
                    | WindowEvent::ScaleFactorChanged { .. }
                    | WindowEvent::Focused(true),
                ..
            } => fill(with_taskbar),
            Event::UserEvent(command) => match command {
                WindowCommand::Ready => {
                    page_due = None;
                    with_taskbar = false;
                    if !has_page {
                        has_page = true;
                        window.set_decorations(false);
                        window.set_resizable(false);
                        window.set_maximizable(false);
                        if window.fullscreen().is_none() {
                            window.set_fullscreen(Some(Fullscreen::Borderless(window.current_monitor())));
                        }
                    }
                }
                WindowCommand::Minimize => {
                    desktop::clear_fullscreen_mark(window.hwnd());
                    window.set_minimized(true);
                }
                WindowCommand::Taskbar(shown) => {
                    with_taskbar = shown;
                    fill(shown);
                }
                WindowCommand::Fill => fill(with_taskbar),
                WindowCommand::Open => open(),
                WindowCommand::Close => ask_page = Some(false),
                WindowCommand::AskToExit => ask_page = Some(true),
                WindowCommand::Asking => answer_due = None,
                WindowCommand::Hide => {
                    desktop::clear_fullscreen_mark(window.hwnd());
                    if tray.show(!state.config().knows_tray) {
                        window.set_visible(false);
                        // The page rests until it is seen again.
                        let _ = webview.set_visible(false);
                        state.remember_tray();
                    } else {
                        tracing::warn!("Windows takes no tray icon, the window is minimized instead");
                        window.set_minimized(true);
                    }
                }
                WindowCommand::SwitchMode => {
                    let restart = || -> Result<()> {
                        let _busy = state.begin()?;
                        state.ensure_save_is_free()?;
                        Args::parse(std::env::args().skip(1))?
                            .restart_command()?
                            .spawn()
                            .context("无法重新打开启动器")?;
                        exit();
                    };
                    if let Err(error) = restart() {
                        desktop::show_error(&format!("无法切换启动模式。{error:#}"));
                    }
                }
                WindowCommand::Exit => exit(),
            },
            _ => {}
        }
        if let Some(is_exit) = ask_page {
            let is_asked = has_page && webview.evaluate_script(&format!("leaveLauncher({is_exit})")).is_ok();
            answer_due = is_asked.then(|| Instant::now() + ANSWER_WAIT);
            leave = !is_asked;
        }
        let question = if desktop::is_english() {
            "The game is still running. Closing the launcher will disconnect the game.\n\nExit anyway?"
        } else {
            "游戏还在运行。关闭启动器后，游戏会断开连接。\n\n确定要关闭吗？"
        };
        if leave && (!state.is_game_running() || desktop::ask_yes_no(question)) {
            exit();
        }
        *control_flow = match (page_due, answer_due) {
            (Some(a), Some(b)) => ControlFlow::WaitUntil(a.min(b)),
            (due, other) => due.or(other).map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        };
    });
}

#[derive(Debug, PartialEq)]
enum WindowCommand {
    // From the page.
    Ready,
    Minimize,
    /// Whether the taskbar can be seen.
    Taskbar(bool),
    Close,
    /// The page has got the question whether to close and takes care of it.
    Asking,
    /// Into the tray.
    Hide,
    SwitchMode,
    Exit,
    /// Shows the window, wherever it is.
    Open,
    // From Windows and the tray.
    AskToExit,
    Fill,
}

impl WindowCommand {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "ready" => Self::Ready,
            "minimize" => Self::Minimize,
            "show-taskbar" => Self::Taskbar(true),
            "hide-taskbar" => Self::Taskbar(false),
            "close" => Self::Close,
            "asking" => Self::Asking,
            "hide" => Self::Hide,
            "exit" => Self::Exit,
            "switch-mode" => Self::SwitchMode,
            "open" => Self::Open,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_window_fits_the_screen() {
        let size = |w, h| first_size(Some(LogicalSize::new(w, h)));
        assert_eq!(first_size(None), LogicalSize::new(1200.0, 675.0));
        assert_eq!(size(1920.0, 1080.0), LogicalSize::new(1200.0, 675.0));
        assert_eq!(size(1200.0, 700.0), LogicalSize::new(1080.0, 630.0));
        assert_eq!(size(0.0, 0.0), MIN_SIZE);
    }

    #[test]
    fn safe_mode_restart_retains_custom_paths_and_toggles_once() {
        let args = Args::parse(
            ["--db", "测试 存档.db", "--pak", "assets.pak", "--port", "5011"].into_iter().map(String::from),
        )
        .unwrap();
        let toggle = |a: &Args| {
            let cmd = a.restart_command().unwrap();
            Args::parse(cmd.get_args().map(|s| s.to_str().unwrap().to_string())).unwrap()
        };
        let safe = toggle(&args);
        assert!(safe.safe_mode && safe.restarting);
        let normal = toggle(&safe);
        assert!(!normal.safe_mode && normal.restarting);
        assert_eq!((normal.port, normal.db, normal.pak), (args.port, args.db, args.pak));
        assert_eq!(WindowCommand::parse("switch-mode"), Some(WindowCommand::SwitchMode));
    }

    #[test]
    fn e05_busy_port_falls_back_to_a_free_one() {
        let busy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = busy.local_addr().unwrap().port();
        let bound = bind_listener(taken).unwrap().local_addr().unwrap();
        assert!(bound.ip().is_loopback());
        let got = bound.port();
        assert_ne!(got, taken);
    }

    #[test]
    fn the_files_folder_is_used_when_it_is_there() {
        let exe_dir = std::env::temp_dir().join(format!("hw_home_{}", std::process::id()));
        fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(home_dir(&exe_dir), exe_dir);
        fs::create_dir_all(exe_dir.join("Files").join("Runtime")).unwrap();
        assert_eq!(home_dir(&exe_dir), exe_dir.join("Files").join("Runtime"));
        fs::remove_dir_all(&exe_dir).unwrap();
    }

    #[test]
    fn only_known_window_commands_are_followed() {
        assert_eq!(WindowCommand::parse("close"), Some(WindowCommand::Close));
        assert_eq!(WindowCommand::parse("show-taskbar"), Some(WindowCommand::Taskbar(true)));
        assert!(["", "drag", "maximize", "Close"].iter().all(|t| WindowCommand::parse(t).is_none()));
    }

    #[test]
    fn bad_arguments_are_reported() {
        let parse = |a: &[&str]| Args::parse(a.iter().map(|s| s.to_string()));
        assert_eq!(parse(&["--headless", "--port", "5"]).unwrap().port, Some(5));
        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--port", "x"]).is_err());
        assert!(parse(&["--what"]).is_err());
    }
}
