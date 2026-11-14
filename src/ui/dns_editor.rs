#![forbid(unsafe_code)]

use crate::service::validation::parse_token_list;
use crate::service::{DnsOverTlsMode, DnsPreset, ProfileDnsConfig, ProfileDnsUpdate};
use crate::ui::components::{GuardedSwitch, LoadingButton};
use crate::ui::controller::NetworkController;
use crate::ui::state::{AppAction, DnsState};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const CUSTOM_PRESET_IDX: u32 = 4;

struct BuiltDnsForm {
    loaded_profile: Rc<RefCell<Option<ProfileDnsConfig>>>,
    error_row: adw::ActionRow,
    apply_row: adw::ActionRow,
    save_btn: LoadingButton,
    render: Rc<dyn Fn(&DnsState)>,
}

/// Controller handle for an active inline or standalone [`DnsEditor`] form.
#[derive(Clone)]
pub struct DnsEditorHandle {
    controller: Arc<NetworkController>,
    target_uuid: Rc<RefCell<String>>,
    is_expanded: Rc<Cell<bool>>,
    built: Rc<RefCell<Option<BuiltDnsForm>>>,
}

impl DnsEditorHandle {
    /// Ensures the currently targeted profile's DNS configuration is requested if not yet loaded.
    pub fn ensure_loaded(&self) {
        let target = self.target_uuid.borrow().clone();
        let already_loaded = self
            .built
            .borrow()
            .as_ref()
            .and_then(|form| form.loaded_profile.borrow().as_ref().map(|p| p.uuid == target))
            .unwrap_or(false);
        if already_loaded {
            return;
        }
        self.controller.dispatch(AppAction::SelectDnsProfile { uuid: target });
    }

    fn render_current(&self) {
        let render = self.built.borrow().as_ref().map(|form| Rc::clone(&form.render));
        if let Some(render) = render {
            render(&self.controller.dns_state());
        }
    }

    /// Switch the profile UUID inspected and edited by this form (e.g. Ethernet profile selector).
    pub fn set_profile(&self, new_uuid: String) {
        if *self.target_uuid.borrow() == new_uuid {
            return;
        }
        (*self.target_uuid.borrow_mut()).clone_from(&new_uuid);
        let render_on_expand = {
            let built_ref = self.built.borrow();
            built_ref.as_ref().map(|form| {
                *form.loaded_profile.borrow_mut() = None;
                if form.error_row.is_visible() {
                    form.error_row.set_visible(false);
                }
                let loading_text = "Loading DNS configuration…";
                if form.apply_row.subtitle().as_deref() != Some(loading_text) {
                    form.apply_row.set_subtitle(loading_text);
                }
                if form.save_btn.widget().is_sensitive() {
                    form.save_btn.widget().set_sensitive(false);
                }
                Rc::clone(&form.render)
            })
        };
        if self.is_expanded.get() {
            if let Some(render) = render_on_expand {
                render(&self.controller.dns_state());
            }
            self.controller.dispatch(AppAction::SelectDnsProfile { uuid: new_uuid });
        }
    }
}

/// Reusable per-connection DNS editor shared across Wi-Fi dialogs, Ethernet dialogs,
/// and Saved Profile Settings dialogs (SSOT).
pub struct DnsEditor;

impl DnsEditor {
    /// Human-readable one-line DNS summary for row subtitles (e.g. `"Cloudflare (1.1.1.1)"`).
    pub fn format_summary(cfg: Option<&ProfileDnsConfig>) -> String {
        let Some(cfg) = cfg else {
            return "Automatic or custom DNS resolvers".to_string();
        };
        if let Some(preset) = DnsPreset::all().into_iter().find(|p| p.matches_config(cfg)) {
            return preset.label().to_string();
        }
        let mut servers = Vec::new();
        servers.extend(cfg.ipv4_dns.iter().cloned());
        servers.extend(cfg.ipv6_dns.iter().cloned());
        if servers.is_empty() {
            "Automatic (DHCP)".to_string()
        } else {
            servers.join(", ")
        }
    }

    /// Attach DNS configuration rows directly into a native `adw::ExpanderRow` so users
    /// can inspect and modify settings inline without jumping between navigation pages.
    pub fn attach_to_expander(
        expander: &adw::ExpanderRow,
        controller: Arc<NetworkController>,
        profile_uuid: String,
    ) -> DnsEditorHandle {
        Self::attach_to_expander_with_on_saved(expander, controller, profile_uuid, None)
    }

    /// Attach DNS configuration rows into an `adw::ExpanderRow`, invoking `on_saved`
    /// once an explicit `Save` succeeds without error.
    pub fn attach_to_expander_with_on_saved(
        expander: &adw::ExpanderRow,
        controller: Arc<NetworkController>,
        profile_uuid: String,
        on_saved: Option<Rc<dyn Fn()>>,
    ) -> DnsEditorHandle {
        let expander_weak = expander.downgrade();
        let on_summary: Rc<dyn Fn(String)> = Rc::new(move |summary| {
            if let Some(exp) = expander_weak.upgrade() {
                let escaped = glib::markup_escape_text(&summary);
                if exp.subtitle().as_str() != escaped.as_str() {
                    exp.set_subtitle(&escaped);
                }
            }
        });

        let is_expanded = Rc::new(Cell::new(expander.is_expanded()));
        let target_uuid = Rc::new(RefCell::new(profile_uuid));
        let built: Rc<RefCell<Option<BuiltDnsForm>>> = Rc::new(RefCell::new(None));
        let handle = DnsEditorHandle {
            controller: Arc::clone(&controller),
            target_uuid: Rc::clone(&target_uuid),
            is_expanded: Rc::clone(&is_expanded),
            built: Rc::clone(&built),
        };

        // Defer constructing heavy DNS EntryRow/ComboRow/Spinner widgets until Settings is expanded.
        let on_saved_cell = Rc::new(RefCell::new(on_saved));
        let on_summary_cell = Rc::new(RefCell::new(Some(on_summary)));
        let ensure_populated = {
            let controller = Arc::clone(&controller);
            let target_uuid = Rc::clone(&target_uuid);
            let built = Rc::clone(&built);
            let on_summary_cell = Rc::clone(&on_summary_cell);
            let on_saved_cell = Rc::clone(&on_saved_cell);

            move |exp: &adw::ExpanderRow| -> bool {
                if built.borrow().is_some() {
                    return false;
                }
                let bundle = build_dns_form(
                    Arc::clone(&controller),
                    Rc::clone(&target_uuid),
                    on_summary_cell.borrow_mut().take(),
                    on_saved_cell.borrow_mut().take(),
                    exp.upcast_ref::<gtk4::Widget>().downgrade(),
                );
                for row in bundle.rows {
                    exp.add_row(&row);
                }
                let render = Rc::clone(&bundle.render);
                *built.borrow_mut() = Some(bundle.form);
                subscribe_dns_updates(&controller, exp.upcast_ref(), render);
                true
            }
        };

        if expander.is_expanded() {
            ensure_populated(expander);
            handle.ensure_loaded();
        }

        let handle_for_expand = handle.clone();
        expander.connect_expanded_notify(move |exp| {
            let expanded = exp.is_expanded();
            is_expanded.set(expanded);
            if expanded {
                let newly_built = ensure_populated(exp);
                if !newly_built {
                    handle_for_expand.render_current();
                }
                handle_for_expand.ensure_loaded();
            }
        });

        handle
    }
}

fn subscribe_dns_updates(
    controller: &Arc<NetworkController>,
    alive_widget: &gtk4::Widget,
    render: Rc<dyn Fn(&DnsState)>,
) {
    let initial_dns = controller.dns_state();
    render(&initial_dns);

    let mut app_rx = controller.subscribe_state();
    let alive_weak = alive_widget.downgrade();
    glib::spawn_future_local(async move {
        let mut prev = initial_dns;
        while let Some(app_state) = app_rx.recv().await {
            if alive_weak.upgrade().is_none() {
                break;
            }
            if app_state.dns != prev {
                prev = app_state.dns;
                render(&prev);
            }
        }
    });
}

struct DnsFormBundle {
    rows: Vec<gtk4::Widget>,
    form: BuiltDnsForm,
    render: Rc<dyn Fn(&DnsState)>,
}

fn build_dns_form(
    controller: Arc<NetworkController>,
    target_uuid: Rc<RefCell<String>>,
    on_summary: Option<Rc<dyn Fn(String)>>,
    on_saved: Option<Rc<dyn Fn()>>,
    alive_widget: glib::WeakRef<gtk4::Widget>,
) -> DnsFormBundle {
    let error_icon = gtk4::Image::from_icon_name("dialog-error-symbolic");
    error_icon.add_css_class("error");
    error_icon.set_valign(gtk4::Align::Center);
    let error_row = adw::ActionRow::builder()
        .title("Could Not Save Settings")
        .visible(false)
        .build();
    error_row.add_prefix(&error_icon);

    let preset_model = gtk4::StringList::new(&[
        DnsPreset::Automatic.label(),
        DnsPreset::Cloudflare.label(),
        DnsPreset::Quad9.label(),
        DnsPreset::Google.label(),
        "Custom",
    ]);
    let preset_combo = adw::ComboRow::builder()
        .title("Preset")
        .model(&preset_model)
        .selected(0)
        .build();

    let ipv4_entry = adw::EntryRow::builder().title("IPv4 DNS Servers").build();
    let ipv6_entry = adw::EntryRow::builder().title("IPv6 DNS Servers").build();

    let ignore_auto_switch = GuardedSwitch::new(false);
    let ignore_auto_row = adw::ActionRow::builder()
        .title("Ignore Automatic DNS")
        .subtitle("Use only the resolvers specified above")
        .activatable_widget(ignore_auto_switch.widget())
        .build();
    ignore_auto_row.add_suffix(ignore_auto_switch.widget());

    let search_entry = adw::EntryRow::builder().title("Search Domains (supports ~.)").build();

    let dot_model = gtk4::StringList::new(&[
        "System Default (-1)",
        "Disabled (0)",
        "Opportunistic (1)",
        "Strict / Required (2)",
    ]);
    let dot_combo = adw::ComboRow::builder()
        .title("DNS over TLS")
        .model(&dot_model)
        .selected(0)
        .build();

    let save_btn = LoadingButton::with_label("Save", &["suggested-action", "pill"]);
    save_btn.widget().set_sensitive(false);
    let apply_row = adw::ActionRow::builder()
        .title("Apply Changes")
        .subtitle("Changes take effect after clicking Save")
        .build();
    apply_row.add_suffix(save_btn.widget());

    let loaded_profile: Rc<RefCell<Option<ProfileDnsConfig>>> = Rc::new(RefCell::new(None));
    let updating_form = Rc::new(Cell::new(false));
    let awaiting_save = Rc::new(Cell::new(false));
    let was_saving = Rc::new(Cell::new(false));
    let is_busy = Rc::new(Cell::new(true));

    let refresh_dirty_indicator: Rc<dyn Fn()> = {
        let prof_ref = Rc::clone(&loaded_profile);
        let ipv4_e = ipv4_entry.clone();
        let ipv6_e = ipv6_entry.clone();
        let search_e = search_entry.clone();
        let ignore_sw = ignore_auto_switch.clone();
        let dot_c = dot_combo.clone();
        let apply_r = apply_row.clone();
        let save_b = save_btn.clone();
        let busy_flag = Rc::clone(&is_busy);
        Rc::new(move || {
            let dirty = match prof_ref.borrow().as_ref() {
                None => false,
                Some(prof) => {
                    parse_token_list(ipv4_e.text().as_str()) != prof.ipv4_dns
                        || parse_token_list(ipv6_e.text().as_str()) != prof.ipv6_dns
                        || ignore_sw.widget().is_active() != prof.ignore_auto_dns
                        || parse_token_list(search_e.text().as_str()) != prof.search_domains
                        || combo_idx_to_dot(dot_c.selected()) != prof.dns_over_tls
                }
            };
            let next_subtitle = if dirty {
                "Unsaved changes — press Save to apply"
            } else {
                "Changes take effect after clicking Save"
            };
            if apply_r.subtitle().as_deref() != Some(next_subtitle) {
                apply_r.set_subtitle(next_subtitle);
            }
            let can_save = dirty && !busy_flag.get();
            if save_b.widget().is_sensitive() != can_save {
                save_b.widget().set_sensitive(can_save);
            }
        })
    };

    // Choosing a preset ONLY updates the draft widgets cleanly; saving requires pressing Save.
    {
        let updating = Rc::clone(&updating_form);
        let ipv4_e = ipv4_entry.clone();
        let ipv6_e = ipv6_entry.clone();
        let ignore_sw = ignore_auto_switch.clone();
        let err_r = error_row.clone();
        let refresh_dirty = Rc::clone(&refresh_dirty_indicator);

        preset_combo.connect_selected_notify(move |combo| {
            if updating.get() {
                return;
            }
            let Some(preset) = preset_from_combo_idx(combo.selected()) else {
                return;
            };
            updating.set(true);
            ipv4_e.set_text(&preset.ipv4_servers().join(", "));
            ipv6_e.set_text(&preset.ipv6_servers().join(", "));
            ignore_sw.set_active_silently(preset != DnsPreset::Automatic);
            updating.set(false);
            err_r.set_visible(false);
            refresh_dirty();
        });
    }

    // Keep Preset dropdown synced to Custom or matching preset when user edits fields directly.
    let sync_preset_dropdown: Rc<dyn Fn()> = {
        let updating = Rc::clone(&updating_form);
        let preset_c = preset_combo.clone();
        let ipv4_e = ipv4_entry.clone();
        let ipv6_e = ipv6_entry.clone();
        let ignore_sw = ignore_auto_switch.clone();
        let err_r = error_row.clone();
        let refresh_dirty = Rc::clone(&refresh_dirty_indicator);
        Rc::new(move || {
            if updating.get() {
                return;
            }
            let target_idx = matching_preset_index(
                ipv4_e.text().as_str(),
                ipv6_e.text().as_str(),
                ignore_sw.widget().is_active(),
            );
            updating.set(true);
            if preset_c.selected() != target_idx {
                preset_c.set_selected(target_idx);
            }
            updating.set(false);
            err_r.set_visible(false);
            refresh_dirty();
        })
    };

    {
        let sync_cb = Rc::clone(&sync_preset_dropdown);
        ipv4_entry.connect_changed(move |_| sync_cb());
    }
    {
        let sync_cb = Rc::clone(&sync_preset_dropdown);
        ipv6_entry.connect_changed(move |_| sync_cb());
    }
    {
        let sync_cb = Rc::clone(&sync_preset_dropdown);
        ignore_auto_switch.connect_user_toggled(move |_| sync_cb());
    }
    {
        let updating = Rc::clone(&updating_form);
        let err_r = error_row.clone();
        let refresh_dirty = Rc::clone(&refresh_dirty_indicator);
        search_entry.connect_changed(move |_| {
            if updating.get() {
                return;
            }
            err_r.set_visible(false);
            refresh_dirty();
        });
    }
    {
        let updating = Rc::clone(&updating_form);
        let err_r = error_row.clone();
        let refresh_dirty = Rc::clone(&refresh_dirty_indicator);
        dot_combo.connect_selected_notify(move |_| {
            if updating.get() {
                return;
            }
            err_r.set_visible(false);
            refresh_dirty();
        });
    }

    // Only dispatching to backend when the explicit Save button is clicked.
    {
        let ctrl = Arc::clone(&controller);
        let uuid_ref = Rc::clone(&target_uuid);
        let prof_ref = Rc::clone(&loaded_profile);
        let ipv4_e = ipv4_entry.clone();
        let ipv6_e = ipv6_entry.clone();
        let search_e = search_entry.clone();
        let ignore_sw = ignore_auto_switch.clone();
        let dot_c = dot_combo.clone();
        let err_r = error_row.clone();
        let awaiting = Rc::clone(&awaiting_save);

        save_btn.widget().connect_clicked(move |_| {
            let is_active = prof_ref.borrow().as_ref().is_some_and(|p| p.is_active);
            let target = uuid_ref.borrow().clone();
            err_r.set_visible(false);
            awaiting.set(true);
            let update = ProfileDnsUpdate {
                ipv4_dns: parse_token_list(ipv4_e.text().as_str()),
                ipv6_dns: parse_token_list(ipv6_e.text().as_str()),
                ignore_auto_dns: ignore_sw.widget().is_active(),
                search_domains: parse_token_list(search_e.text().as_str()),
                dns_over_tls: combo_idx_to_dot(dot_c.selected()),
                apply_now: is_active,
            };
            ctrl.dispatch(AppAction::UpdateProfileDns { uuid: target, update });
        });
    }

    let prev_busy: Cell<Option<bool>> = Cell::new(None);

    let render_state: Rc<dyn Fn(&DnsState)> = {
        let uuid_ref = Rc::clone(&target_uuid);
        let prof_ref = Rc::clone(&loaded_profile);
        let updating = Rc::clone(&updating_form);
        let awaiting = Rc::clone(&awaiting_save);
        let was_saving_flag = Rc::clone(&was_saving);
        let busy_flag = is_busy;
        let preset_c = preset_combo.clone();
        let ipv4_e = ipv4_entry.clone();
        let ipv6_e = ipv6_entry.clone();
        let search_e = search_entry.clone();
        let ignore_sw = ignore_auto_switch;
        let dot_c = dot_combo.clone();
        let save_b = save_btn.clone();
        let apply_r = apply_row.clone();
        let err_r = error_row.clone();
        let refresh_dirty = Rc::clone(&refresh_dirty_indicator);
        let on_saved_cb = on_saved;

        Rc::new(move |dns: &DnsState| {
            if alive_widget.upgrade().is_none() {
                return;
            }

            let target = uuid_ref.borrow().clone();
            let matching_prof = dns.overview.selected_profile.as_ref().filter(|p| p.uuid == target);

            let busy = dns.is_saving || !dns.is_loaded || matching_prof.is_none();
            busy_flag.set(busy);
            if prev_busy.get() != Some(busy) {
                prev_busy.set(Some(busy));
                preset_c.set_sensitive(!busy);
                ipv4_e.set_sensitive(!busy);
                ipv6_e.set_sensitive(!busy);
                ignore_sw.widget().set_sensitive(!busy);
                search_e.set_sensitive(!busy);
                dot_c.set_sensitive(!busy);
            }
            save_b.set_loading(dns.is_saving);
            refresh_dirty();

            let finished_save = was_saving_flag.get() && !dns.is_saving;
            was_saving_flag.set(dns.is_saving);

            if finished_save && awaiting.get() {
                awaiting.set(false);
                if let Some(ref err) = dns.last_error {
                    err_r.set_subtitle(&glib::markup_escape_text(err));
                    err_r.set_visible(true);
                } else {
                    err_r.set_visible(false);
                    apply_r.set_subtitle("Saved");
                    if let Some(ref cb) = on_saved_cb {
                        cb();
                    }
                }
            }

            let Some(prof) = matching_prof else {
                return;
            };

            if prof_ref.borrow().as_ref() != Some(prof) {
                *prof_ref.borrow_mut() = Some(prof.clone());
                updating.set(true);
                let ipv4_joined = prof.ipv4_dns.join(", ");
                let ipv6_joined = prof.ipv6_dns.join(", ");
                let search_joined = prof.search_domains.join(", ");
                if ipv4_e.text().as_str() != ipv4_joined {
                    ipv4_e.set_text(&ipv4_joined);
                }
                if ipv6_e.text().as_str() != ipv6_joined {
                    ipv6_e.set_text(&ipv6_joined);
                }
                if search_e.text().as_str() != search_joined {
                    search_e.set_text(&search_joined);
                }
                if ignore_sw.widget().is_active() != prof.ignore_auto_dns {
                    ignore_sw.set_active_silently(prof.ignore_auto_dns);
                }
                let target_dot = dot_to_combo_idx(prof.dns_over_tls);
                if dot_c.selected() != target_dot {
                    dot_c.set_selected(target_dot);
                }
                let target_preset = matching_preset_index(&ipv4_joined, &ipv6_joined, prof.ignore_auto_dns);
                if preset_c.selected() != target_preset {
                    preset_c.set_selected(target_preset);
                }
                updating.set(false);

                refresh_dirty();
                if let Some(ref cb) = on_summary {
                    cb(DnsEditor::format_summary(Some(prof)));
                }
            }
        })
    };

    let form = BuiltDnsForm {
        loaded_profile,
        error_row: error_row.clone(),
        apply_row: apply_row.clone(),
        save_btn,
        render: Rc::clone(&render_state),
    };

    let rows: Vec<gtk4::Widget> = vec![
        error_row.upcast(),
        preset_combo.upcast(),
        ipv4_entry.upcast(),
        ipv6_entry.upcast(),
        ignore_auto_row.upcast(),
        search_entry.upcast(),
        dot_combo.upcast(),
        apply_row.upcast(),
    ];

    DnsFormBundle {
        rows,
        form,
        render: render_state,
    }
}

fn preset_from_combo_idx(idx: u32) -> Option<DnsPreset> {
    DnsPreset::all().get(idx as usize).copied()
}

fn matching_preset_index(ipv4_text: &str, ipv6_text: &str, ignore_auto: bool) -> u32 {
    let ipv4 = parse_token_list(ipv4_text);
    let ipv6 = parse_token_list(ipv6_text);
    let ipv4_refs: Vec<&str> = ipv4.iter().map(String::as_str).collect();
    let ipv6_refs: Vec<&str> = ipv6.iter().map(String::as_str).collect();

    for (idx, preset) in DnsPreset::all().into_iter().enumerate() {
        let matched = match preset {
            DnsPreset::Automatic => ipv4_refs.is_empty() && ipv6_refs.is_empty() && !ignore_auto,
            _ => {
                ignore_auto
                    && ipv4_refs.as_slice() == preset.ipv4_servers()
                    && ipv6_refs.as_slice() == preset.ipv6_servers()
            }
        };
        if matched {
            return idx as u32;
        }
    }
    CUSTOM_PRESET_IDX
}

fn dot_to_combo_idx(mode: DnsOverTlsMode) -> u32 {
    match mode {
        DnsOverTlsMode::Default => 0,
        DnsOverTlsMode::Off => 1,
        DnsOverTlsMode::Opportunistic => 2,
        DnsOverTlsMode::Strict => 3,
    }
}

fn combo_idx_to_dot(idx: u32) -> DnsOverTlsMode {
    match idx {
        1 => DnsOverTlsMode::Off,
        2 => DnsOverTlsMode::Opportunistic,
        3 => DnsOverTlsMode::Strict,
        _ => DnsOverTlsMode::Default,
    }
}
