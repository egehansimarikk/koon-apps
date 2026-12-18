//! Material You 3 look and the small runtime of the Slint-based Kōon apps
//! (`koon-hub`, `koon-welcome`).
//!
//! * `ui/koon.slint` holds the theme and the components. Apps import it as
//!   `@koon`; their `build.rs` maps that name to the file.
//! * [`appearance`] resolves light or dark, the wallpaper accent and the
//!   surface colours tinted by it ([`appearance::Surfaces`]).
//! * [`task`] and [`runtime`] run an app as *message → state → window*: all
//!   state lives in one struct, background work returns messages, and after
//!   each batch of messages the window's properties are brought up to date.
//! * [`model`] updates Slint list models in place.

pub mod appearance;
pub mod model;
pub mod runtime;
pub mod task;
#[cfg(feature = "testing")]
pub mod testing;

pub use koon_sys::{LogBuffer, LogStream};
pub use model::{LogModel, sync_model};
pub use runtime::{App, Dispatch, run};
pub use task::Task;

/// What a badge, banner or log line expresses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Idle,
    Info,
    Ok,
    Warn,
    Err,
}

/// Connects a window to the shared globals and converts [`Kind`]
/// to the `Kind` of the generated code. Use it once, next to
/// `slint::include_modules!()`, whose root file must export `Theme`, `Tr`,
/// `Preferences` and `Kind`.
#[macro_export]
macro_rules! ui_bindings {
    () => {
        impl From<$crate::Kind> for Kind {
            fn from(kind: $crate::Kind) -> Self {
                match kind {
                    $crate::Kind::Idle => Self::Idle,
                    $crate::Kind::Info => Self::Info,
                    $crate::Kind::Ok => Self::Ok,
                    $crate::Kind::Warn => Self::Warn,
                    $crate::Kind::Err => Self::Err,
                }
            }
        }

        /// Answers translation lookups and fills in the language menu.
        /// Call it before the window is shown.
        pub fn bind_shared<W>(
            ui: &W,
            shared: &$crate::appearance::Shared,
            on_language: impl Fn(koon_i18n::Lang) + 'static,
            on_appearance: impl Fn() + 'static,
        ) where
            W: slint::ComponentHandle,
            for<'a> Tr<'a>: slint::Global<'a, W>,
            for<'a> Preferences<'a>: slint::Global<'a, W>,
            for<'a> Theme<'a>: slint::Global<'a, W>,
        {
            let lang = shared.lang.clone();
            ui.global::<Tr>().on_lookup(move |key, _| lang.get().t(&key).into());
            let names: Vec<slint::SharedString> =
                koon_i18n::Lang::ALL.iter().map(|l| l.native_name().into()).collect();
            let preferences = ui.global::<Preferences>();
            preferences.set_languages(std::rc::Rc::new(slint::VecModel::from(names)).into());
            preferences.on_choose_language(move |index| {
                let lang = usize::try_from(index).ok().and_then(|i| koon_i18n::Lang::ALL.get(i));
                if let Some(lang) = lang {
                    on_language(*lang);
                }
            });
            preferences.on_next_appearance(on_appearance);
            sync_shared(ui, shared);
        }

        /// Brings colours and language up to date.
        pub fn sync_shared<W>(ui: &W, shared: &$crate::appearance::Shared)
        where
            W: slint::ComponentHandle,
            for<'a> Tr<'a>: slint::Global<'a, W>,
            for<'a> Preferences<'a>: slint::Global<'a, W>,
            for<'a> Theme<'a>: slint::Global<'a, W>,
        {
            let (theme, colors) = (ui.global::<Theme>(), shared.colors);
            theme.set_appearance(shared.mode.index());
            theme.set_accent_dark(colors.dark.accent);
            theme.set_on_accent_dark(colors.dark.on_accent);
            theme.set_accent_light(colors.light.accent);
            theme.set_on_accent_light(colors.light.on_accent);
            let (dark, light) = (colors.dark.surfaces, colors.light.surfaces);
            theme.set_background_dark(dark.background);
            theme.set_rail_dark(dark.rail);
            theme.set_surface_dark(dark.surface);
            theme.set_surface_high_dark(dark.surface_high);
            theme.set_surface_highest_dark(dark.surface_highest);
            theme.set_surface_lowest_dark(dark.surface_lowest);
            theme.set_outline_dark(dark.outline);
            theme.set_background_light(light.background);
            theme.set_rail_light(light.rail);
            theme.set_surface_light(light.surface);
            theme.set_surface_high_light(light.surface_high);
            theme.set_surface_highest_light(light.surface_highest);
            theme.set_surface_lowest_light(light.surface_lowest);
            theme.set_outline_light(light.outline);
            let index = koon_i18n::Lang::ALL.iter().position(|l| *l == shared.lang.get()).unwrap_or(0);
            let index = i32::try_from(index).unwrap_or(0);
            let preferences = ui.global::<Preferences>();
            preferences.set_language(index);
            // Changing the revision makes every text ask again.
            ui.global::<Tr>().set_revision(index);
        }
    };
}
