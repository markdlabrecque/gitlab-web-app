//! Remembers the window's size and position. Tauri's plugin skips windows with several webviews.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{LogicalSize, PhysicalPosition, Window};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Placement {
    /// Logical, so it means the same on screens with another scale.
    size: (f64, f64),
    /// Physical. Wayland doesn't tell, and ignores it.
    position: (i32, i32),
    maximized: bool,
}

pub struct WindowState {
    path: PathBuf,
    current: Mutex<Option<Placement>>,
}

impl WindowState {
    pub fn load(path: PathBuf) -> Self {
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            path,
            current: Mutex::new(saved),
        }
    }

    pub fn restore(&self, window: &Window) -> tauri::Result<()> {
        let Some(saved) = *self.current.lock().unwrap() else {
            return Ok(());
        };
        window.set_size(LogicalSize::new(saved.size.0, saved.size.1))?;
        let (x, y) = saved.position;
        // The screen it was on may be gone.
        let visible = window.available_monitors()?.iter().any(|monitor| {
            let (corner, size) = (monitor.position(), monitor.size());
            (corner.x..corner.x + size.width as i32).contains(&x)
                && (corner.y..corner.y + size.height as i32).contains(&y)
        });
        if visible {
            window.set_position(PhysicalPosition::new(x, y))?;
        }
        if saved.maximized {
            window.maximize()?;
        }
        Ok(())
    }

    /// Call when the window moved or changed size.
    pub fn track(&self, window: &Window) -> tauri::Result<()> {
        if window.is_minimized()? || window.is_fullscreen()? {
            return Ok(());
        }
        let maximized = window.is_maximized()?;
        let size = window
            .inner_size()?
            .to_logical::<f64>(window.scale_factor()?);
        let position = window.outer_position().unwrap_or_default();
        let mut current = self.current.lock().unwrap();
        *current = match *current {
            // Keep the size to go back to.
            Some(before) if maximized => Some(Placement {
                maximized,
                ..before
            }),
            _ => Some(Placement {
                size: (size.width, size.height),
                position: (position.x, position.y),
                maximized,
            }),
        };
        Ok(())
    }

    pub fn save(&self) {
        if let Some(placement) = *self.current.lock().unwrap() {
            let json = serde_json::to_vec(&placement).expect("plain data");
            if let Err(error) = std::fs::write(&self.path, json) {
                eprintln!("Can't save the window size: {error}");
            }
        }
    }
}
