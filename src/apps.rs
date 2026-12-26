//! Brightness per app: the displays of the monitor showing a chosen app, or all of them, are held
//! at a level while it is in the foreground. The foreground is watched only while there are rules.
use crate::platform::apps::{error, in_front, running, watch};
use crate::ui::{AppRule, SettingsWindow};
use crate::{App, with_app};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;

thread_local! {
    /// The exe name and monitor of the last app in front, other than Dimly and the taskbar.
    static FRONT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

impl App {
    /// Watches the foreground while there are rules, and applies the rule of the app in front.
    pub fn watch_apps(&mut self) {
        let on = !self.config.apps.is_empty();
        watch(on);
        if !on {
            // It would go out of date.
            FRONT.set(None);
        } else if let Some(front) = in_front() {
            FRONT.set(front);
        }
        self.hold_front();
    }

    /// Holds the displays for `front`, the exe name and monitor of the app now in front. The same
    /// app coming back, as after the flyout, does not undo a change the user made meanwhile.
    pub fn app_in_front(&mut self, front: Option<(String, String)>) {
        if FRONT.with_borrow(|f| *f != front) {
            FRONT.set(front);
            self.hold_front();
        }
    }

    fn hold_front(&mut self) {
        let hold = FRONT.with_borrow(|front| {
            let (exe, monitor) = front.as_ref()?;
            let rule = self.config.apps.iter().find(|r| r.0 == *exe)?;
            Some((monitor.clone(), rule.1))
        });
        #[cfg(feature = "trace")]
        crate::trace::event(&format!("app hold {hold:?}"));
        if self.app_hold != hold {
            self.rehold(|a| a.app_hold = hold);
        }
    }

    /// Makes a change to what is held, then sends the displays whose level it changed.
    pub fn rehold(&mut self, change: impl FnOnce(&mut Self)) {
        let before: Vec<_> = (0..self.entries.len()).map(|i| self.held(i)).collect();
        change(self);
        for (i, before) in before.into_iter().enumerate() {
            if self.held(i) != before
                && let Some(value) = self.entries[i].value
            {
                self.set(i, value);
            }
        }
        self.update_rows();
    }

    /// The level display `i` is held at by the app in front; hidden ones are left alone.
    pub fn held(&self, i: usize) -> Option<u32> {
        let (monitor, level) = self.app_hold.as_ref()?;
        let here = *monitor == self.entries[i].monitor && !monitor.is_empty();
        let held = (here || !self.config.app_monitor_only) && !self.prefs(i).hidden;
        held.then_some(*level)
    }

    /// A change by the user ends an app's hold, starting from its level.
    pub fn end_app_hold(&mut self) {
        for i in 0..self.entries.len() {
            if let Some(level) = self.held(i) {
                self.entries[i].value = Some(level);
            }
        }
        self.app_hold = None;
    }
}

/// Connects the Apps page of the settings window.
pub fn bind(ui: &SettingsWindow) {
    with_app(|a| {
        ui.set_app_rules(rules(&a.config.apps));
        ui.set_app_monitor_only(a.config.app_monitor_only);
    });
    ui.set_app_error(error().unwrap_or_default().into());
    ui.on_app_monitor_only_toggled(|on| {
        with_app(|a| {
            a.rehold(|a| a.config.app_monitor_only = on);
            a.config.save();
        })
    });
    let weak = ui.as_weak();
    ui.on_apps_requested(move || {
        let Some(ui) = weak.upgrade() else { return };
        let taken = with_app(|a| {
            a.config
                .apps
                .iter()
                .map(|r| r.0.clone())
                .collect::<Vec<_>>()
        });
        let apps = running().into_iter().filter(|exe| !taken.contains(exe));
        let choices = std::iter::once("Add an app…".into()).chain(apps.map(SharedString::from));
        ui.set_running_apps(ModelRc::new(VecModel::from_iter(choices)));
    });
    let weak = ui.as_weak();
    ui.on_app_added(move |exe| edit(&weak, |apps| apps.push((exe.to_string(), 50))));
    ui.on_app_changed(|i, level| {
        with_app(|a| {
            if let Some(rule) = a.config.apps.get_mut(i as usize) {
                rule.1 = level.clamp(0, 100) as u32;
            }
            a.config.save();
            a.hold_front();
        })
    });
    let weak = ui.as_weak();
    ui.on_app_removed(move |i| {
        edit(&weak, |apps| {
            apps.remove(i as usize);
        })
    });
}

fn rules(apps: &[(String, u32)]) -> ModelRc<AppRule> {
    let rules = apps.iter().map(|(exe, level)| AppRule {
        exe: exe.into(),
        level: *level as i32,
    });
    ModelRc::new(VecModel::from_iter(rules))
}

fn edit(ui: &slint::Weak<SettingsWindow>, f: impl FnOnce(&mut Vec<(String, u32)>)) {
    let Some(ui) = ui.upgrade() else { return };
    with_app(|a| {
        f(&mut a.config.apps);
        a.config.save();
        ui.set_app_rules(rules(&a.config.apps));
        a.watch_apps();
    });
}
