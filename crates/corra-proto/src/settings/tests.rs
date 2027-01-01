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
            modes: &[],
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
                                        || m.if_offered == Some(true)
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
fn plan_mode_stays_plan_in_another_harness() {
    let none: [Choice; 0] = [];
    for (target, from) in [
        (AgentKind::Claude, AgentKind::Codex),
        (AgentKind::Codex, AgentKind::Claude),
        (AgentKind::Antigravity, AgentKind::Claude),
        (AgentKind::Claude, AgentKind::Opencode),
    ] {
        let f = fitted(target, &mode("plan"), from, &none).unwrap();
        assert_eq!(f.settings.permission_mode.as_deref(), Some("plan"));
    }
}

#[test]
fn auto_falls_back_to_accept_edits_on_a_model_without_auto_mode() {
    let plain = [model("plain", false, &[])];
    let f = fitted(AgentKind::Claude, &mode("agent"), AgentKind::Codex, &plain).unwrap();
    assert_eq!(f.settings.permission_mode.as_deref(), Some("acceptEdits"));
    let own = fitted(AgentKind::Claude, &mode("auto"), AgentKind::Claude, &plain).unwrap();
    assert_eq!(own.settings.permission_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(own.changes.len(), 1);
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
fn a_mode_only_some_accounts_get_is_used_only_where_the_agent_offers_it() {
    let agy = HarnessInfo::of(AgentKind::Antigravity);
    let offered = [Choice {
        id: "auto".into(),
        ..Default::default()
    }];
    for (from, wanted) in [
        (AgentKind::Antigravity, "auto"),
        (AgentKind::Claude, "auto"),
        (AgentKind::Codex, "agent"),
    ] {
        for (modes, runs_in) in [(&[][..], "acceptEdits"), (&offered[..], "auto")] {
            let models = Models {
                modes,
                ..Default::default()
            };
            let f = fit(&agy, &mode(wanted), &HarnessInfo::of(from), models).unwrap();
            assert_eq!(
                f.settings.permission_mode.as_deref(),
                Some(runs_in),
                "{from:?}"
            );
        }
    }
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
    let foreign_own = fitted(AgentKind::Codex, &mode("default"), AgentKind::Codex, &none).unwrap();
    assert_eq!(
        foreign_own.settings.permission_mode.as_deref(),
        Some("read-only")
    );
    assert_eq!(foreign_own.changes.len(), 1);
}

#[test]
fn no_mode_becomes_the_explicit_default_also_in_another_harness() {
    let none: [Choice; 0] = [];
    let codex = fitted(
        AgentKind::Codex,
        &AgentSettings::default(),
        AgentKind::Codex,
        &none,
    )
    .unwrap();
    let never_asks = Some(BYPASS_EVERYTHING);
    assert_eq!(codex.settings.permission_mode.as_deref(), never_asks);
    assert!(codex.changes.is_empty());
    let child = fitted(
        AgentKind::Codex,
        &AgentSettings::default(),
        AgentKind::Claude,
        &none,
    )
    .unwrap();
    assert_eq!(child.settings.permission_mode.as_deref(), never_asks);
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
    assert_eq!(f.changes.len(), 3);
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
fn every_harness_starts_in_its_freest_mode_and_has_one_that_asks_first() {
    for kind in AgentKind::ALL {
        let h = HarnessInfo::of(kind);
        let freest = h.modes.iter().rfind(|m| m.access == Some(Access::Full));
        assert_eq!(Some(h.default_mode.as_str()), freest.map(|m| m.id.as_str()));
        assert_eq!(access(&h, h.asking_mode().unwrap()), Access::Read);
    }
}
