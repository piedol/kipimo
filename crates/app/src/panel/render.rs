//! Putting readings into the panel's views.

use super::build::warn_or;
use super::*;

/// Header, Protection, Disk and the recommendation.
pub(super) fn render_static() {
    let rec = app::recommendation();
    let reasons = app::reasons(rec.as_ref());
    with_views(|v, slow| {
        // Header.
        let (sym, color, title) = if reasons.is_empty() {
            (
                "checkmark.circle.fill",
                NSColor::systemGreenColor(),
                tr("Mac Health: Good"),
            )
        } else {
            (
                "exclamationmark.triangle.fill",
                NSColor::systemOrangeColor(),
                tr("Mac Health: Needs attention"),
            )
        };
        v.status_icon.setImage(ui::symbol(sym, 18.0).as_deref());
        v.status_icon.setContentTintColor(Some(&color));
        v.status_title.setStringValue(&ns(&title));
        let m = app::model();
        let sub = if reasons.is_empty() {
            trf(
                "{model} · {size} memory",
                &[
                    ("model", &m.name),
                    ("size", &format::memory(m.memory_bytes)),
                ],
            )
        } else {
            reasons
                .iter()
                .map(|r| r.text())
                .collect::<Vec<_>>()
                .join(" · ")
        };
        v.status_sub.setStringValue(&ns(&sub));
        v.status_sub.setToolTip(Some(&ns(&format!(
            "{} ({}, {})",
            m.name, m.identifier, m.chip
        ))));

        // Protection.
        if let Some(x) = &slow.xprotect {
            if x.installed {
                v.protection.set_symbol("checkmark.shield.fill");
                v.protection
                    .icon
                    .setContentTintColor(Some(&NSColor::systemGreenColor()));
                let mut parts = vec![tr("XProtect is on")];
                if let Some(ver) = &x.version {
                    parts.push(trf("definitions {version}", &[("version", ver)]));
                }
                if let Some(t) = x.updated.and_then(|t| t.elapsed().ok()) {
                    parts.push(trf(
                        "updated {when}",
                        &[("when", &format::days_ago(t.as_secs()))],
                    ));
                }
                v.protection.set_detail(&parts.join(" · "));
                v.protection.set_tip(&match x.remediator_version.as_deref() {
                    Some(r) => trf(
                        "macOS's built-in malware protection. XProtect Remediator {version}. It checks apps when they open and scans in the background.",
                        &[("version", r)],
                    ),
                    None => tr(
                        "macOS's built-in malware protection. It checks apps when they open and scans in the background.",
                    ),
                });
            } else {
                v.protection.set_symbol("exclamationmark.shield");
                v.protection
                    .icon
                    .setContentTintColor(Some(&NSColor::systemOrangeColor()));
                v.protection
                    .set_detail(&tr("XProtect's definitions weren't found on this Mac"));
            }
        }

        v.disk.render(&slow.drives);

        // Recommendation.
        match &rec {
            Some(r) => {
                v.rec
                    .set_symbol(if r.nag { "lightbulb.max" } else { "lightbulb" });
                v.rec.icon.setContentTintColor(Some(&warn_or(r.nag, 0.6)));
                v.rec.value.setStringValue(&ns(&r.title));
                v.rec.set_detail(&r.detail);
                v.place_recommendation_buttons(&r.button.0);
                v.rec_button.setHidden(false);
                v.rec_later.setHidden(false);
            }
            None => {
                v.rec.set_symbol("lightbulb");
                v.rec.icon.setContentTintColor(Some(&white(0.6)));
                v.rec.value.setStringValue(&ns(&tr("Nothing needs doing")));
                v.rec.set_detail(&tr("Disk space and the Trash look fine."));
                v.rec_button.setHidden(true);
                v.rec_later.setHidden(true);
            }
        }
    });
    STATE.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.recommendation = rec;
        }
    });
}

fn battery_symbol(pct: u8, charging: bool) -> String {
    let level = match pct {
        0..=12 => "0",
        13..=37 => "25",
        38..=62 => "50",
        63..=87 => "75",
        _ => "100",
    };
    if charging {
        "battery.100percent.bolt".into()
    } else {
        format!("battery.{level}percent")
    }
}

pub(super) fn render_live(l: &Live) {
    with_views(|v, _| {
        // Memory.
        if let Some(m) = &l.memory {
            v.memory
                .set_value(&m.pressure_percent.to_string(), &tr("% pressure"));
            v.memory.set_detail(&trf(
                "{used} of {total} used",
                &[
                    ("used", &format::memory(m.used)),
                    ("total", &format::memory(m.total)),
                ],
            ));
            let color = match m.level {
                Some(PressureLevel::Critical) => NSColor::systemRedColor(),
                Some(PressureLevel::Warning) => NSColor::systemOrangeColor(),
                _ => white(0.85),
            };
            v.memory_bar.set(m.pressure_percent as f64 / 100.0, &color);
            let tip = [
                trf(
                    "Used {used} (apps {apps}, wired {wired}, compressed {compressed})",
                    &[
                        ("used", &format::memory(m.used)),
                        ("apps", &format::memory(m.app)),
                        ("wired", &format::memory(m.wired)),
                        ("compressed", &format::memory(m.compressed)),
                    ],
                ),
                trf(
                    "Cached files {size}",
                    &[("size", &format::memory(m.cached))],
                ),
                trf(
                    "Swap {used} of {total}",
                    &[
                        ("used", &format::memory(m.swap_used)),
                        ("total", &format::memory(m.swap_total)),
                    ],
                ),
            ];
            v.memory.set_tip(&tip.join("\n"));
        }

        // Battery and power.
        let watts = l.power.system_watts;
        let chip = l.power.chip.map(|c| c.total());
        match &l.battery {
            Some(b) => {
                v.battery.title.setStringValue(&ns(&tr("Battery")));
                v.battery.set_symbol(&battery_symbol(b.percent, b.charging));
                v.battery.set_value(&b.percent.to_string(), "%");
                let state = if b.charging {
                    match b.minutes_to_full {
                        Some(m) => trf(
                            "Charging · {time} to full",
                            &[("time", &format::minutes(m))],
                        ),
                        None => tr("Charging"),
                    }
                } else if b.on_ac {
                    if b.percent < 100 {
                        tr("On power · not charging")
                    } else {
                        tr("On power · charged")
                    }
                } else {
                    match b.minutes_to_empty {
                        Some(m) => trf("{time} left", &[("time", &format::minutes(m))]),
                        None => tr("On battery · estimating"),
                    }
                };
                v.battery.set_detail(&state);
                v.battery_bar.set(
                    b.percent as f64 / 100.0,
                    &warn_or(b.percent <= 10 && !b.on_ac, 0.85),
                );
                let mut tip = Vec::new();
                if let Some(c) = &b.condition {
                    tip.push(trf(
                        "Condition: {condition}",
                        &[("condition", &engine_text::battery_condition(c))],
                    ));
                }
                if let Some(c) = b.cycle_count {
                    tip.push(trn(c as u64, "{n} charge cycle", "{n} charge cycles"));
                }
                if let Some(c) = b.max_capacity_percent {
                    tip.push(trf(
                        "Maximum capacity {percent}%",
                        &[("percent", &c.to_string())],
                    ));
                }
                if let Some(p) = l.power.chip {
                    tip.push(trf(
                        "Chip {total} W (CPU {cpu}, GPU {gpu}, Neural Engine {ane})",
                        &[
                            ("total", &format::decimal(p.total(), 1)),
                            ("cpu", &format::decimal(p.cpu_watts, 1)),
                            ("gpu", &format::decimal(p.gpu_watts, 1)),
                            ("ane", &format::decimal(p.ane_watts, 1)),
                        ],
                    ));
                }
                v.battery.set_tip(&tip.join("\n"));
            }
            None => {
                // A desktop Mac: show the power draw as the main value.
                v.battery.title.setStringValue(&ns(&tr("Power")));
                v.battery.set_symbol("powerplug");
                match watts.or(chip) {
                    Some(w) => v.battery.set_value(&format!("{w:.0}"), &tr("W")),
                    None => v.battery.set_value("–", ""),
                }
                v.battery.set_detail(&if watts.is_some() {
                    tr("Whole Mac")
                } else {
                    tr("Chip")
                });
                v.battery_bar.set(0.0, &white(0.85));
            }
        }
        let watts_text = match (watts, chip) {
            (Some(w), _) if l.battery.is_some() => {
                trf("{watts} W", &[("watts", &format::decimal(w, 1))])
            }
            (None, Some(c)) if l.battery.is_some() => {
                trf("{watts} W chip", &[("watts", &format::decimal(c, 1))])
            }
            _ => String::new(),
        };
        v.battery.accessory.setStringValue(&ns(&watts_text));
        v.battery
            .accessory
            .setToolTip(Some(&ns(&tr("Power the whole Mac is drawing right now"))));

        // CPU.
        if let Some(c) = &l.cpu {
            v.cpu.set_value(&format::percent(c.total), &tr("% load"));
            let values = c.per_core.iter().map(|p| *p as f64 / 100.0).collect();
            v.cores
                .set(&white(0.8), ui::Paint::Columns(values, v.cores_gap));
        }
        let hot = l.thermal.is_some_and(|t| t >= ThermalState::Serious);
        match &l.temperature {
            Some(t) => {
                v.cpu
                    .accessory
                    .setStringValue(&ns(&format!("{:.0} °C", t.cpu_avg)));
                v.cpu.accessory.setTextColor(Some(&warn_or(hot, 0.6)));
                let (avg, max) = (format!("{:.0}", t.cpu_avg), format!("{:.0}", t.cpu_max));
                let tip = match t.gpu_avg {
                    Some(g) => trf(
                        "CPU {average} °C average, {hottest} °C hottest, GPU {gpu} °C",
                        &[
                            ("average", &avg),
                            ("hottest", &max),
                            ("gpu", &format!("{g:.0}")),
                        ],
                    ),
                    None => trf(
                        "CPU {average} °C average, {hottest} °C hottest",
                        &[("average", &avg), ("hottest", &max)],
                    ),
                };
                v.cpu.accessory.setToolTip(Some(&ns(&tip)));
            }
            None => {
                v.cpu
                    .accessory
                    .setStringValue(&ns(&if hot { tr("Hot") } else { String::new() }))
            }
        }
        match l.top_processes.first() {
            Some(p) => v
                .cpu
                .set_detail(&format!("{} {}%", p.name, format::percent(p.percent))),
            None => v.cpu.set_detail(""),
        }
        let top = l
            .top_processes
            .iter()
            .map(|p| format!("{}  {}%", p.name, format::percent(p.percent)))
            .collect::<Vec<_>>()
            .join("\n");
        let cores = l
            .cpu
            .as_ref()
            .map(|c| {
                trf(
                    "{cores} · user {user}%, system {system}%",
                    &[
                        (
                            "cores",
                            &trn(c.per_core.len() as u64, "{n} core", "{n} cores"),
                        ),
                        ("user", &format!("{:.0}", c.user)),
                        ("system", &format!("{:.0}", c.system)),
                    ],
                )
            })
            .unwrap_or_default();
        v.cpu.set_tip(&format!(
            "{cores}\n\n{}\n{top}",
            tr("Busiest apps (100% = one core):")
        ));

        // Network.
        if let Some(n) = &l.network {
            let (d, du) = split_rate(n.down_bytes_per_sec);
            v.network.set_value(&format!("↓ {d}"), &du);
            let (u, uu) = split_rate(n.up_bytes_per_sec);
            v.up_value.setStringValue(&ns(&format!("↑ {u}")));
            let uw = ui::text_width(&v.up_value);
            v.up_unit.setStringValue(&ns(&uu));
            v.up_unit.setFrame(rect(PAD + uw + 3.0, 64.0, 60.0, 16.0));
            // The value row uses a smaller font than other cards; align the unit to it.
            let dw = ui::text_width(&v.network.value);
            v.network
                .unit
                .setFrame(rect(PAD + dw + 3.0, 36.0, 60.0, 16.0));
            v.network.set_tip(&tr(
                "Download and upload across Wi‑Fi, Ethernet and cellular",
            ));
        }
    });
}

fn split_rate(bps: f64) -> (String, String) {
    let s = format::rate(bps);
    match s.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (s, String::new()),
    }
}

fn device_symbol(d: &BtDevice) -> &'static str {
    let n = d.name.to_lowercase();
    match d.category.as_str() {
        _ if n.contains("airpods max") => "airpodsmax",
        _ if n.contains("airpods pro") => "airpodspro",
        _ if n.contains("airpods") => "airpods",
        "Keyboard" => "keyboard",
        "Mouse" => "computermouse",
        "Trackpad" => "rectangle.and.hand.point.up.left",
        "Headset" | "Headphones" => "headphones",
        "Gamepad" => "gamecontroller",
        _ => "dot.radiowaves.left.and.right",
    }
}

pub(super) fn render_devices(devices: &[BtDevice]) {
    let limit = settings::get().bluetooth_pct;
    with_views(|v, _| {
        v.devices
            .set_symbol(devices.first().map(device_symbol).unwrap_or("headphones"));
        if devices.is_empty() {
            v.devices.detail.setHidden(false);
            v.devices
                .set_detail(&tr("No connected devices report a battery"));
        } else {
            v.devices.detail.setHidden(true);
        }
        for (i, (name, parts)) in v.device_rows.iter().enumerate() {
            match devices.get(i) {
                Some(d) => {
                    name.setStringValue(&ns(&d.name));
                    parts.setStringValue(&ns(&format::parts(&d.parts)));
                    let low = d.lowest().is_some_and(|p| p < limit);
                    parts.setTextColor(Some(&warn_or(low, 0.6)));
                    name.setHidden(false);
                    parts.setHidden(false);
                }
                None => {
                    name.setHidden(true);
                    parts.setHidden(true);
                }
            }
        }
        let tip = devices
            .iter()
            .map(|d| format!("{}: {}", d.name, format::parts(&d.parts)))
            .collect::<Vec<_>>()
            .join("\n");
        v.devices.set_tip(&tip);
    });
}
