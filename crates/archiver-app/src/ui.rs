//! Petites briques visuelles façon shadcn/ui : cartes, badges, titres, barre de progression.
//! Les couleurs viennent toutes du thème de gpui-component, pour suivre le mode clair/sombre.

use std::sync::{Arc, OnceLock};

use gpui::{div, img, prelude::*, px, App, Div, FontWeight, Hsla, Image, ImageFormat, Img, Pixels, SharedString};
use gpui_component::{h_flex, v_flex, ActiveTheme, Theme};

/// Taille du texte de base (gpui-component met 16 px) : toute l'interface est un peu plus petite.
pub const BASE_TEXT: f32 = 14.0;

/// Applique la taille du texte de base. À refaire après chaque changement de thème, qui la remet
/// à sa valeur par défaut.
pub fn apply_text_size(cx: &mut App) {
    cx.global_mut::<Theme>().font_size = px(BASE_TEXT);
}

/// Le logo d'Agora, en noir et blanc : il prend la couleur principale du thème, comme les
/// boutons (blanc sur fond sombre, noir sur fond clair).
pub fn logo(size: f32, dark: bool) -> Img {
    static DARK: OnceLock<Arc<Image>> = OnceLock::new();
    static LIGHT: OnceLock<Arc<Image>> = OnceLock::new();
    let (cell, bytes): (&OnceLock<Arc<Image>>, &'static [u8]) = if dark {
        (&DARK, include_bytes!("../assets/agora-64-dark.png"))
    } else {
        (&LIGHT, include_bytes!("../assets/agora-64-light.png"))
    };
    let image = cell
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())))
        .clone();
    img(image).size(px(size)).flex_none()
}

/// Les couleurs du thème dont on a besoin, copiées une fois par rendu.
#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub muted_fg: Hsla,
    pub border: Hsla,
    pub primary: Hsla,
    pub primary_fg: Hsla,
    pub accent: Hsla,
    pub sidebar: Hsla,
    pub sidebar_fg: Hsla,
    pub sidebar_border: Hsla,
    pub sidebar_accent: Hsla,
    pub danger: Hsla,
    pub success: Hsla,
    pub radius: Pixels,
    pub radius_lg: Pixels,
}

impl Pal {
    pub fn of(cx: &App) -> Self {
        let t = cx.theme();
        Pal {
            bg: t.background,
            fg: t.foreground,
            muted: t.muted,
            muted_fg: t.muted_foreground,
            border: t.border,
            primary: t.primary,
            primary_fg: t.primary_foreground,
            accent: t.accent,
            sidebar: t.sidebar,
            sidebar_fg: t.sidebar_foreground,
            sidebar_border: t.sidebar_border,
            sidebar_accent: t.sidebar_accent,
            danger: t.danger,
            success: t.success,
            radius: t.radius,
            radius_lg: t.radius_lg,
        }
    }
}

/// Carte : fond, bordure fine, coins arrondis, marge intérieure.
pub fn card(p: Pal) -> Div {
    v_flex()
        .w_full()
        .gap_3()
        .p_5()
        .bg(p.bg)
        .border_1()
        .border_color(p.border)
        .rounded(p.radius_lg)
        .shadow_sm()
}

/// Titre de carte avec une ligne d'explication en gris.
pub fn card_header(p: Pal, title: impl Into<SharedString>, description: impl Into<SharedString>) -> Div {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(div().text_sm().text_color(p.muted_fg).child(description.into()))
}

pub fn muted(p: Pal, text: impl Into<SharedString>) -> Div {
    div().text_sm().text_color(p.muted_fg).child(text.into())
}

pub fn label(p: Pal, text: impl Into<SharedString>) -> Div {
    div()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.fg)
        .child(text.into())
}

/// Petit badge arrondi.
pub fn badge(p: Pal, text: impl Into<SharedString>) -> Div {
    div()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .border_1()
        .border_color(p.border)
        .bg(p.muted)
        .text_xs()
        .text_color(p.muted_fg)
        .child(text.into())
}

/// Badge plein, couleur principale : ce qui est nouveau.
pub fn badge_new(p: Pal, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .bg(p.primary)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.primary_fg)
        .child(text.into())
}

/// Badge plein, rouge : ce qui demande de l'attention (une évaluation).
pub fn badge_alert(p: Pal, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px_2()
        .py(px(1.))
        .rounded_full()
        .bg(p.danger)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(gpui::white())
        .child(text.into())
}

/// Bandeau de message (succès ou erreur).
pub fn banner(p: Pal, text: impl Into<SharedString>, error: bool) -> Div {
    let tone = if error { p.danger } else { p.success };
    h_flex()
        .w_full()
        .gap_2()
        .px_4()
        .py_2()
        .rounded(p.radius)
        .border_1()
        .border_color(tone.opacity(0.4))
        .bg(tone.opacity(0.08))
        .text_sm()
        .text_color(p.fg)
        .child(div().size(px(8.)).rounded_full().bg(tone))
        .child(div().flex_1().child(text.into()))
}

/// Barre de progression (0.0 à 1.0).
pub fn progress_bar(p: Pal, fraction: f32) -> Div {
    let f = fraction.clamp(0.0, 1.0);
    div()
        .w_full()
        .h(px(8.))
        .rounded_full()
        .bg(p.muted)
        .child(div().h_full().rounded_full().bg(p.primary).w(gpui::relative(f)))
}

/// Case à cocher dessinée à la main (carré arrondi, coche ✓).
pub fn checkbox(p: Pal, checked: bool) -> Div {
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.))
        .rounded(px(4.))
        .border_1();
    if checked {
        base.bg(p.primary)
            .border_color(p.primary)
            .text_color(p.primary_fg)
            .text_xs()
            .child("✓")
    } else {
        base.border_color(p.muted_fg.opacity(0.6))
    }
}

/// Espace vide centré, pour les listes vides.
pub fn empty_state(p: Pal, title: impl Into<SharedString>, text: impl Into<SharedString>) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .gap_2()
        .py_12()
        .border_1()
        .border_color(p.border)
        .rounded(p.radius_lg)
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(div().text_sm().text_color(p.muted_fg).child(text.into()))
}
