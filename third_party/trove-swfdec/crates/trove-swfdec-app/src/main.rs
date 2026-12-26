//! Trove SWF Inspector — a GPUI desktop front end for the trove-swfdec
//! parsing crates.

mod detail;
mod export;
mod preview;
mod scripts;
mod source;
mod source_browser;
mod tag_tree;
mod workspace;

use gpui_kit::{AppContext as _, Bounds, Size, WindowBounds, WindowOptions, application, px, init, open_window};
use gpui_kit::component::TitleBar;
use workspace::Workspace;

fn main() {
    application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            init(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    Size {
                        width: px(1280.),
                        height: px(820.),
                    },
                    cx,
                ))),
                ..TitleBar::window_options()
            };

            open_window(options, cx, |window, cx| {
                cx.new(|cx| Workspace::new(window, cx))
            })
            .expect("failed to open inspector window");
        });
}
