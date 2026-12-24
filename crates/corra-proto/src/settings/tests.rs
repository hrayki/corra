use super::*;
use crate::AgentKind;

fn mode(m: &str) -> AgentSettings {
    AgentSettings {
        permission_mode: Some(m.into()),
        ..Default::default()
    }
}

fn access(h: &HarnessInfo, id: &str) -> Access {
    h.mode(id).and_then(|m| m.access).unwrap()
}

fn model(id: &str, auto: bool, efforts: &[&str]) -> Choice {
    Choice {
        id: id.into(),
        name: id.into(),
        supports_auto_mode: Some(auto),
        efforts: Some(
            efforts
                .iter()
                .map(|e| Choice {
                    id: (*e).into(),
                    name: effort_name(e),
                    ..Default::default()
                })
                .collect(),
        ),
        ..Default::default()
    }
}

fn fitted(
    target: AgentKind,
    wanted: &AgentSettings,
    from: AgentKind,
    list: &[Choice],
) -> Result<Fitted, NoMode> {
    fit(
        &HarnessInfo::of(target),
        wanted,
        &HarnessInfo::of(from),
        Models {
            current: list.first().map(|m| m.id.as_str()),
            list,
        },
    )
}

#[test]
fn a_fitted_mode_never_allows_more_than_the_mode_it_came_from() {
    let plain = [model("plain", false, &[])];
    let auto = [model("auto-capable", true, &[])];
    for source in AgentKind::ALL {
        let s = HarnessInfo::of(source);
        let wanted: Vec<Option<String>> = s
            .modes
            .iter()
            .map(|m| Some(m.id.clone()))
            .chain([None, Some("docs".into())])
            .collect();
        for target in AgentKind::ALL {
            let t = HarnessInfo::of(target);
            for w in &wanted {
                let level = w
                    .as_deref()
                    .or(Some(s.default_mode.as_str()))
                    .and_then(|id| s.mode(id))
                    .and_then(|m| m.access)
                    .unwrap_or(Access::Read);
                for list in [&[][..], &plain[..], &auto[..]] {
                    let asked = AgentSettings {
                        permission_mode: w.clone(),
                        ..Default::default()
                    };
                    let case = format!("{source:?} {w:?} -> {target:?} on {list:?}");
                    match fitted(target, &asked, source, list) {
                        Ok(f) => {
                            let got = f.settings.permission_mode.clone().expect(&case);
                            if source == target && w.as_deref() == Some("docs") && t.custom_modes {
                                assert_eq!(got, "docs", "{case}");
                                continue;
                            }
                            assert!(access(&t, &got) <= level, "{case}: got {got}");
                            if source != target && w.as_deref() != Some(got.as_str()) {
                                assert!(
                                    t.modes.iter().all(|m| m.access.unwrap() > level
                                        || access(&t, &got) >= m.access.unwrap()
                                        || (m.auto_mode == Some(true) && list == &plain[..])),
                                    "{case}: {got} isn't the closest"
                                );
                            }
                        }
                        Err(_) => assert!(
                            t.modes.iter().all(|m| m.access.unwrap() > level),
                            "{case}: refused though a mode fits"
                        ),
                    }
                }
            }
        }
    }
}

#[test]
fn modes_from_another_harness_land_where_the_access_matches() {
    let none: [Choice; 0] = [];
    let get = |t, m: &str, f| {
        fitted(t, &mode(m), f, &none)
            .unwrap()
            .settings
            .permission_mode
            .unwrap()
    };
    assert_eq!(
        get(AgentKind::Codex, "acceptEdits", AgentKind::Claude),
        "read-only"
    );
    assert_eq!(
        get(AgentKind::Codex, "default", AgentKind::Claude),
        "read-only"
    );
    assert_eq!(get(AgentKind::Codex, "auto", AgentKind::Claude), "agent");
    assert_eq!(
        get(AgentKind::Claude, "workspace-write", AgentKind::Codex),
        "acceptEdits"
    );
    assert_eq!(
        get(AgentKind::Claude, "read-only", AgentKind::Codex),
        "default"
    );
    assert_eq!(get(AgentKind::Claude, "plan", AgentKind::Codex), "plan");
    assert_eq!(get(AgentKind::Codex, "plan", AgentKind::Claude), "plan");
    assert_eq!(
        get(AgentKind::Antigravity, "plan", AgentKind::Claude),
        "plan"
    );
    assert_eq!(get(AgentKind::Claude, "plan", AgentKind::Opencode), "plan");
    assert_eq!(
        get(AgentKind::Antigravity, "workspace-write", AgentKind::Codex),
        "acceptEdits"
    );
    assert_eq!(get(AgentKind::Claude, "build", AgentKind::Opencode), "auto");
    assert_eq!(
        get(AgentKind::Codex, "bypassPermissions", AgentKind::Opencode),
        "bypassPermissions"
    );
    let refused = fitted(
        AgentKind::Opencode,
        &mode("acceptEdits"),
        AgentKind::Claude,
        &none,
    )
    .unwrap_err();
    assert_eq!(refused.target, "OpenCode");
    assert_eq!(refused.mode, "Accept edits");
}

#[test]
fn auto_falls_back_to_accept_edits_on_a_model_without_auto_mode() {
    let plain = [model("plain", false, &[])];
    let f = fitted(AgentKind::Claude, &mode("agent"), AgentKind::Codex, &plain).unwrap();
    assert_eq!(f.settings.permission_mode.as_deref(), Some("acceptEdits"));
    let own = fitted(AgentKind::Claude, &mode("auto"), AgentKind::Claude, &plain).unwrap();
    assert_eq!(own.settings.permission_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(
        own.notices(),
        ["Runs in Accept edits, because Auto isn't available on plain."]
    );
    let capable = [model("capable", true, &[])];
    let kept = fitted(
        AgentKind::Claude,
        &mode("auto"),
        AgentKind::Claude,
        &capable,
    )
    .unwrap();
    assert_eq!(kept.settings.permission_mode.as_deref(), Some("auto"));
    assert!(kept.changes.is_empty());
}

#[test]
fn a_custom_mode_is_left_to_its_own_harness_and_counts_as_the_least_access_elsewhere() {
    let none: [Choice; 0] = [];
    let own = fitted(
        AgentKind::Opencode,
        &mode("docs"),
        AgentKind::Opencode,
        &none,
    )
    .unwrap();
    assert_eq!(own.settings.permission_mode.as_deref(), Some("docs"));
    assert!(own.changes.is_empty());
    let child = fitted(AgentKind::Claude, &mode("docs"), AgentKind::Opencode, &none).unwrap();
    assert_eq!(child.settings.permission_mode.as_deref(), Some("default"));
    let typo = fitted(AgentKind::Codex, &mode("docs"), AgentKind::Codex, &none).unwrap();
    assert_eq!(typo.settings.permission_mode.as_deref(), Some("read-only"));
    let foreign_own = fitted(
        AgentKind::Codex,
        &mode("acceptEdits"),
        AgentKind::Codex,
        &none,
    )
    .unwrap();
    assert_eq!(
        foreign_own.settings.permission_mode.as_deref(),
        Some("read-only")
    );
    assert_eq!(
        foreign_own.notices(),
        [
            "Runs in Read-only, the Codex mode closest to Claude Code's Accept edits that allows no more."
        ]
    );
}

#[test]
fn no_mode_becomes_the_explicit_default_and_another_harness_counts_its_own_default() {
    let none: [Choice; 0] = [];
    let codex = fitted(
        AgentKind::Codex,
        &AgentSettings::default(),
        AgentKind::Codex,
        &none,
    )
    .unwrap();
    assert_eq!(codex.settings.permission_mode.as_deref(), Some("agent"));
    assert!(codex.changes.is_empty());
    let child = fitted(
        AgentKind::Codex,
        &AgentSettings::default(),
        AgentKind::Claude,
        &none,
    )
    .unwrap();
    assert_eq!(child.settings.permission_mode.as_deref(), Some("read-only"));
}

#[test]
fn effort_goes_to_the_nearest_lower_one_the_model_offers_and_models_stay_home() {
    let none: [Choice; 0] = [];
    let wanted = |e: &str| AgentSettings {
        model: Some("gpt-6".into()),
        effort: Some(e.into()),
        permission_mode: Some("workspace-write".into()),
        account: None,
    };
    let f = fitted(AgentKind::Claude, &wanted("ultra"), AgentKind::Codex, &none).unwrap();
    assert_eq!(f.settings.effort.as_deref(), Some("max"));
    assert_eq!(f.settings.model, None);
    assert_eq!(
        f.notices(),
        [
            "Uses Claude Code's default model, because Codex's model gpt-6 doesn't carry over.",
            "Runs in Accept edits, the Claude Code mode closest to Codex's Workspace access that allows no more.",
            "Runs at Max effort, because Claude Code doesn't offer Ultra.",
        ]
    );
    let low = fitted(
        AgentKind::Claude,
        &wanted("minimal"),
        AgentKind::Codex,
        &none,
    )
    .unwrap();
    assert_eq!(low.settings.effort.as_deref(), Some("low"));
    let gpt = [model("gpt-6", false, &["low", "medium", "high", "xhigh"])];
    let asked = AgentSettings {
        effort: Some("max".into()),
        ..mode("auto")
    };
    let codex = fitted(AgentKind::Codex, &asked, AgentKind::Claude, &gpt).unwrap();
    assert_eq!(codex.settings.effort.as_deref(), Some("xhigh"));
    let unknown = fitted(AgentKind::Codex, &asked, AgentKind::Claude, &none).unwrap();
    assert_eq!(unknown.settings.effort.as_deref(), Some("max"));
}

#[test]
fn two_fits_in_a_row_report_each_field_once_from_where_it_started() {
    let none: [Choice; 0] = [];
    let plain = [model("plain", false, &["low", "high"])];
    let carried = fitted(AgentKind::Claude, &mode("agent"), AgentKind::Codex, &none).unwrap();
    assert_eq!(carried.settings.permission_mode.as_deref(), Some("auto"));
    let mut next = carried.settings.clone();
    next.effort = Some("medium".into());
    let own = fitted(AgentKind::Claude, &next, AgentKind::Claude, &plain).unwrap();
    let both = carried.then(own);
    assert_eq!(
        both.settings.permission_mode.as_deref(),
        Some("acceptEdits")
    );
    assert_eq!(both.settings.effort.as_deref(), Some("low"));
    assert_eq!(both.changes.len(), 2);
    assert!(
        matches!(&both.changes[0], Change::Mode { from, to, .. } if from == "agent" && to == "acceptEdits")
    );
    assert_eq!(
        both.notices()[0],
        "Runs in Accept edits, the Claude Code mode closest to Codex's Auto review that allows no more."
    );
}

#[test]
fn a_session_only_changes_what_its_harness_reports_at_runtime() {
    let mut reported = HarnessInfo::of(AgentKind::Opencode);
    reported.supports_fork = true;
    let h = HarnessInfo::of(AgentKind::Opencode).with_session(Some(&reported));
    assert!(h.supports_fork);
    let mut stale = HarnessInfo::of(AgentKind::Codex);
    stale.supports_fork = false;
    stale.supports_fork_at_turn = false;
    let h = HarnessInfo::of(AgentKind::Codex).with_session(Some(&stale));
    assert!(h.supports_fork && h.supports_fork_at_turn);
    let mut agy = HarnessInfo::of(AgentKind::Antigravity);
    agy.supports_fork = false;
    assert!(
        !HarnessInfo::of(AgentKind::Antigravity)
            .with_session(Some(&agy))
            .supports_fork
    );
}

#[test]
fn every_harness_names_a_default_mode_it_offers_and_ranks_every_mode() {
    for h in HarnessInfo::all() {
        assert!(h.mode(&h.default_mode).is_some(), "{}", h.name);
        assert!(h.modes.iter().all(|m| m.access.is_some()), "{}", h.name);
    }
}
