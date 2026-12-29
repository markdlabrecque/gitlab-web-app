mod gitlab;
mod index;
mod logic;
mod store;
mod sync;
mod token;
mod window_state;
mod worker;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, RwLock};

use serde::Serialize;
use tauri::webview::{DownloadEvent, NewWindowResponse, WebviewBuilder};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, RunEvent, State, Url, WebviewUrl,
    Window, WindowEvent,
};
use tauri_plugin_opener::OpenerExt;

use index::{Hit, Kind};
use logic::NewWindow;
use window_state::WindowState;
use worker::{Request, Status};

struct App {
    /// `None` until set up.
    gitlab: RwLock<Option<Url>>,
    config: PathBuf,
    data: sync::Data,
    status: Mutex<Status>,
    epoch: worker::Epoch,
    requests: mpsc::Sender<Request>,
    palette_open: AtomicBool,
}

impl App {
    fn gitlab(&self) -> Option<Url> {
        self.gitlab.read().unwrap().clone()
    }
}

fn layout(window: &Window) -> tauri::Result<()> {
    let size = window
        .inner_size()?
        .to_logical::<f64>(window.scale_factor()?);
    if let Some(view) = window.get_webview("gitlab") {
        view.set_position(LogicalPosition::new(0.0, 0.0))?;
        view.set_size(size)?;
    }
    if let Some(view) = window.get_webview("palette") {
        let (x, y, w, h) = logic::palette_rect(size.width, size.height);
        view.set_position(LogicalPosition::new(x, y))?;
        view.set_size(LogicalSize::new(w, h))?;
    }
    Ok(())
}

fn set_palette(app: &AppHandle, open: bool) -> tauri::Result<()> {
    let state = app.state::<App>();
    // Without a GitLab there is nothing behind the palette to go back to.
    let open = open || state.gitlab().is_none();
    state.palette_open.store(open, Ordering::SeqCst);
    let (Some(palette), Some(gitlab)) = (app.get_webview("palette"), app.get_webview("gitlab"))
    else {
        return Ok(());
    };
    if open {
        palette.show()?;
        layout(&palette.window())?;
        palette.emit_to("palette", "opened", ())?;
        palette.set_focus()
    } else {
        palette.hide()?;
        gitlab.set_focus()
    }
}

// Commands marked `async` run off the main thread, so they can't make the window stutter.

#[tauri::command]
fn hide_palette(app: AppHandle) -> Result<(), String> {
    set_palette(&app, false).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn search(state: State<App>, query: String) -> Vec<Hit> {
    let index = state.data.index.read().unwrap();
    index.search(&query)
}

/// Opens an item from the index, or one of a project's sub-pages.
#[tauri::command]
fn open_item(
    app: AppHandle,
    state: State<App>,
    kind: Kind,
    id: i64,
    page: Option<String>,
) -> Result<(), String> {
    let mut path = {
        let index = state.data.index.read().unwrap();
        let item = index
            .get((kind, id))
            .ok_or("This is no longer in the index.")?;
        item.web_path.clone()
    };
    if let Some(page) = page {
        path += logic::project_page(&page).ok_or("unknown page")?;
    }
    let url = state
        .gitlab()
        .and_then(|gitlab| logic::resolve_path(&gitlab, &path))
        .ok_or("not a GitLab path")?;
    let gitlab = app.get_webview("gitlab").ok_or("no GitLab view")?;
    gitlab.navigate(url).map_err(|e| e.to_string())?;
    set_palette(&app, false).map_err(|e| e.to_string())?;
    state.data.pick((kind, id)).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_status(state: State<App>) -> Status {
    state.status.lock().unwrap().clone()
}

#[derive(Serialize)]
struct Settings {
    url: Option<Url>,
}

#[tauri::command]
fn get_settings(state: State<App>) -> Settings {
    Settings {
        url: state.gitlab(),
    }
}

/// Checks and stores the GitLab address and token. An empty token keeps the stored one.
#[tauri::command]
async fn save_settings(app: AppHandle, url: String, token: String) -> Result<(), String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = handle.state::<App>();
        let url = logic::parse_gitlab_url(&url)?;
        let typed = token.trim();
        let secret = if typed.is_empty() {
            token::load(&url)?.ok_or("Enter an access token.")?
        } else {
            typed.to_owned()
        };
        gitlab::Client::new(&url, &secret, || false)
            .check()
            .map_err(|e| e.to_string())?;
        if !typed.is_empty() {
            token::save(&url, typed)?;
        }
        let config = serde_json::json!({ "url": url }).to_string();
        std::fs::write(&state.config, config).map_err(|e| format!("Can't save settings: {e}"))?;

        let moved = state.gitlab().as_ref() != Some(&url);
        *state.gitlab.write().unwrap() = Some(url.clone());
        state.epoch.bump();
        state
            .requests
            .send(Request::Sync)
            .map_err(|e| e.to_string())?;
        if moved {
            let gitlab = handle.get_webview("gitlab").ok_or("no GitLab view")?;
            gitlab.navigate(url).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn resync(state: State<App>) -> Result<(), String> {
    state
        .requests
        .send(Request::FullSync)
        .map_err(|e| e.to_string())
}

fn on_new_window(app: &AppHandle, url: Url) {
    let app = app.clone();
    // Deferred: changing webviews inside the engine's own callback can deadlock.
    tauri::async_runtime::spawn(async move {
        let handle = app.clone();
        let result = app.run_on_main_thread(move || {
            let state = handle.state::<App>();
            let Some(gitlab) = state.gitlab() else {
                return;
            };
            let outcome = match logic::classify(&gitlab, &url) {
                NewWindow::TogglePalette => {
                    let open = !state.palette_open.load(Ordering::SeqCst);
                    set_palette(&handle, open).map_err(|e| e.to_string())
                }
                NewWindow::Internal => match handle.get_webview("gitlab") {
                    Some(view) => view.navigate(url).map_err(|e| e.to_string()),
                    None => Ok(()),
                },
                NewWindow::External => handle
                    .opener()
                    .open_url(url.as_str(), None::<&str>)
                    .map_err(|e| e.to_string()),
                NewWindow::Ignore => Ok(()),
            };
            if let Err(error) = outcome {
                eprintln!("{error}");
            }
        });
        if let Err(error) = result {
            eprintln!("{error}");
        }
    });
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let config_dir = app.path().app_config_dir()?;
    let data_dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&config_dir)?;
    std::fs::create_dir_all(&data_dir)?;

    let config = config_dir.join("config.json");
    let gitlab = logic::gitlab_url(
        std::env::var("GITLAB_URL").ok(),
        std::fs::read_to_string(&config).ok(),
    );
    let data = sync::Data::load(store::Store::open(&data_dir.join("index.db"))?)?;
    let (requests, received) = mpsc::channel();
    app.manage(App {
        gitlab: RwLock::new(gitlab.clone()),
        config,
        data,
        status: Mutex::default(),
        epoch: worker::Epoch::default(),
        requests,
        palette_open: AtomicBool::new(false),
    });

    let window = tauri::window::WindowBuilder::new(app, "main")
        .title("GitLab")
        .inner_size(1280.0, 860.0)
        .min_inner_size(400.0, 300.0)
        .build()?;
    let window_state = WindowState::load(data_dir.join("window.json"));
    window_state.restore(&window)?;
    app.manage(window_state);

    let handle = app.handle().clone();
    // Linux only has a downloads folder setting if xdg-user-dirs has written one.
    let downloads = match app.path().download_dir() {
        Ok(folder) => folder,
        Err(_) => app.path().home_dir()?.join("Downloads"),
    };
    std::fs::create_dir_all(&downloads)?;
    let start = match gitlab {
        Some(url) => url,
        None => "about:blank".parse()?,
    };
    let view = WebviewBuilder::new("gitlab", WebviewUrl::External(start))
        .initialization_script(include_str!("inject.js"))
        // Tauri's own handler would swallow GitLab's drag-and-drop uploads.
        .disable_drag_drop_handler()
        .on_new_window(move |url, _| {
            on_new_window(&handle, url);
            NewWindowResponse::Deny
        })
        .on_download(move |_, event| {
            if let DownloadEvent::Requested { destination, .. } = event {
                if let Some(name) = destination.file_name() {
                    *destination = logic::free_path(&downloads, name);
                }
            }
            true
        });
    let origin = LogicalPosition::new(0.0, 0.0);
    window.add_child(view, origin, window.inner_size()?)?;

    // Added second so it stacks above GitLab.
    let palette = window.add_child(
        WebviewBuilder::new("palette", WebviewUrl::App("index.html".into())),
        origin,
        LogicalSize::new(640.0, 420.0),
    )?;
    palette.hide()?;
    layout(&window)?;
    set_palette(app.handle(), false)?;

    let tracked = window.clone();
    window.on_window_event(move |event| {
        let state = tracked.state::<WindowState>();
        let result = match event {
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                layout(&tracked).and_then(|()| state.track(&tracked))
            }
            WindowEvent::Moved(_) => state.track(&tracked),
            _ => Ok(()),
        };
        if let Err(error) = result {
            eprintln!("{error}");
        }
    });

    let handle = app.handle().clone();
    std::thread::spawn(move || worker::run(handle, received));
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_opener::Builder::new()
                // Its script would swallow GitLab's `target="_blank"` links.
                .open_js_links_on_click(false)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            search,
            open_item,
            hide_palette,
            get_status,
            get_settings,
            save_settings,
            resync
        ])
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("failed to start")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<WindowState>().save();
            }
        });
}
