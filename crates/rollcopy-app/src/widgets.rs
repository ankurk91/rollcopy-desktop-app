//! Small UI helpers shared by the panes.

use gpui_kit::assets::IconName;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::button::Button;
use gpui_kit::component::{Icon, Sizable as _, Theme};
use gpui_kit::*;

pub(crate) fn section_label(text: &'static str, theme: &Theme) -> impl IntoElement {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
        .child(text)
}

/// How serious a message is: it decides the icon shown before it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tone {
    Warning,
    Error,
}

/// The icon that goes before every warning (a triangle) and error (a
/// circle), in the tone's colour.
pub(crate) fn tone_icon(tone: Tone, theme: &Theme) -> impl IntoElement {
    let (icon, color) = match tone {
        Tone::Warning => (IconName::TriangleAlert, theme.warning),
        Tone::Error => (IconName::CircleAlert, theme.danger),
    };
    div()
        .flex_none()
        .child(Icon::new(icon).small().text_color(color))
}

/// A banner's text with its tone's icon before it.
pub(crate) fn with_tone(
    tone: Tone,
    text: impl IntoElement,
    theme: &Theme,
) -> impl IntoElement {
    h_flex()
        .gap_2()
        .items_center()
        .child(tone_icon(tone, theme))
        .child(div().flex_1().min_w_0().child(text))
}

pub(crate) fn muted(text: String, theme: &Theme) -> impl IntoElement {
    div()
        .text_sm()
        .text_color(theme.muted_foreground)
        .child(text)
}

pub(crate) fn detail(label: &str, value: &str, theme: &Theme) -> impl IntoElement {
    v_flex()
        .text_xs()
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(label.to_owned()),
        )
        .child(div().child(value.to_owned()))
}

pub(crate) fn gb(bytes: u64) -> String {
    format!("{:.0} GB", bytes as f64 / 1e9)
}

/// A button with the hand cursor (gpui-component defaults to the arrow).
pub(crate) fn btn(id: impl Into<ElementId>) -> Button {
    Button::new(id).cursor_pointer()
}

/// Whether this window draws its own title bar and buttons. GNOME on
/// Wayland doesn't draw them for apps (no server-side decorations), so
/// Rollcopy must; window managers that do (Cinnamon, KDE, X11) keep theirs.
pub(crate) fn client_decorated(window: &Window) -> bool {
    matches!(window.window_decorations(), Decorations::Client { .. })
}

/// Whether Rollcopy draws the title bar itself: always on Windows, so it
/// follows Rollcopy's theme rather than Windows' light or dark setting;
/// Windows keeps the frame, and the buttons and dragging stay its own
/// (snap layouts included). On Linux, where the window draws its own frame.
pub(crate) fn draws_title_bar(window: &Window) -> bool {
    cfg!(windows) || client_decorated(window)
}

/// The app's icon and a window's name, for a title bar Rollcopy draws.
pub(crate) fn app_title(name: &'static str) -> impl IntoElement {
    h_flex()
        .gap_2()
        .items_center()
        .text_sm()
        .child(img(crate::about::APP_ICON).size(px(16.)))
        .child(name)
}

/// The title bar options for a window titled `title` (the name in the
/// taskbar and Alt+Tab). Windows hides its own title bar: see
/// [`draws_title_bar`].
pub(crate) fn titlebar(title: &'static str) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: cfg!(windows),
        ..Default::default()
    }
}

/// Which decorations to ask for. Server-side by default; debug builds can
/// try the client-side look on any desktop with `ROLLCOPY_CSD=1`.
pub(crate) fn requested_decorations() -> Option<WindowDecorations> {
    if cfg!(debug_assertions) && std::env::var_os("ROLLCOPY_CSD").is_some() {
        Some(WindowDecorations::Client)
    } else {
        None
    }
}

/// The window background to ask for. Transparent on Linux, so the shadow
/// around a self-drawn frame (GNOME on Wayland) can be see-through; the
/// window's own content stays opaque. Opaque on Windows, where a
/// transparent background also hides the native title bar's text and
/// buttons.
pub(crate) fn window_background() -> WindowBackgroundAppearance {
    if cfg!(windows) {
        WindowBackgroundAppearance::Opaque
    } else {
        WindowBackgroundAppearance::Transparent
    }
}

/// The window frame when Rollcopy draws its own (GNOME on Wayland): a 1 px
/// edge with resize handles, and no drawn shadow. A shadow needs a
/// see-through margin around the window; with software rendering (virtual
/// machines, no GPU) that margin came out as a solid grey band, so there is
/// none. Elsewhere this is a plain wrapper.
pub(crate) fn window_frame() -> gpui_kit::component::WindowBorder {
    gpui_kit::component::window_border()
        .shadow_size(px(0.))
        .resize_hit_size(px(6.))
}

/// A dialog: `card` centred over a dimmed window. Clicks on the backdrop
/// are swallowed, so the view behind doesn't react.
pub(crate) fn overlay(id: &'static str, card: AnyElement) -> AnyElement {
    div()
        .id(id)
        .absolute()
        .inset_0()
        .bg(hsla(0., 0., 0., 0.45))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(card)
        .into_any_element()
}

/// A large icon, for empty states.
pub(crate) fn big_icon(icon: IconName, color: Hsla) -> impl IntoElement {
    Icon::new(icon).with_size(px(48.)).text_color(color)
}

/// The icon for a photo or a video.
pub(crate) fn kind_icon(kind: rollcopy_library::MediaKind) -> IconName {
    match kind {
        rollcopy_library::MediaKind::Video => IconName::Video,
        rollcopy_library::MediaKind::Photo => IconName::Image,
    }
}
