mod app;
mod audio;
mod dyncolor;
mod library;
mod lyrics;
mod media;
mod settings;
mod shapes;
mod stream;
mod theme;
mod ytdlp;

use std::path::PathBuf;

use gpui::{
    App, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions, actions, point, prelude::*, px, size,
};

use app::{MusicApp, NextTrack, OpenFolder, PlayPause, PrevTrack};

actions!(m3music, [Quit]);

fn main() {
    // Library root: first CLI arg, else ~/Music.
    let root = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| settings::Settings::load().library)
        .or_else(dirs::audio_dir)
        .or_else(|| dirs::home_dir().map(|h| h.join("Music")))
        .unwrap_or_else(|| PathBuf::from("."));

    Application::new().run(move |cx: &mut App| {
        let (open, quit) = if cfg!(target_os = "macos") { ("cmd-o", "cmd-q") } else { ("ctrl-o", "ctrl-q") };
        cx.bind_keys([KeyBinding::new(open, OpenFolder, None), KeyBinding::new(quit, Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![Menu {
            name: "M3 Music".into(),
            items: vec![MenuItem::action("Open Folder…", OpenFolder), MenuItem::action("Quit", Quit)],
        },
            Menu {
                name: "Playback".into(),
                items: vec![
                    MenuItem::action("Play / Pause   (Space)", PlayPause),
                    MenuItem::action("Next   (→)", NextTrack),
                    MenuItem::action("Previous   (←)", PrevTrack),
                ],
            },
        ]);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1280.), px(820.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("M3 Music".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(16.))),
                }),
                window_min_size: Some(size(px(960.), px(700.))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| MusicApp::new(root, window, cx)),
        )
        .unwrap();
        cx.activate(true);
    });
}
