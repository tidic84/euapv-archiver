#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! Agora : tes cours de l'UAPV, ton emploi du temps et ton archive, appli de bureau en Rust
//! (GPUI + gpui-component, style shadcn).

mod app;
mod ui;

use gpui::{px, size, App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions};
use gpui_component::Root;

fn main() {
    let app = Application::new();
    app.run(move |cx: &mut App| {
        // Indispensable avant d'utiliser les composants (thème, raccourcis des champs texte...).
        gpui_component::init(cx);
        ui::apply_text_size(cx);

        let bounds = Bounds::centered(None, size(px(1180.), px(780.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Agora".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(860.), px(560.))),
            // Linux : relie la fenêtre au raccourci agora.desktop (icône, nom dans le dock).
            app_id: Some("agora".into()),
            ..Default::default()
        };

        cx.spawn(async move |cx| {
            cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| app::ArchiverApp::new(window, cx));
                // Le premier niveau de la fenêtre doit être un Root de gpui-component.
                cx.new(|cx| Root::new(view, window, cx))
            })?;
            Ok::<_, anyhow::Error>(())
        })
        .detach();

        // Fermer la dernière fenêtre quitte l'appli (Linux et Windows).
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
