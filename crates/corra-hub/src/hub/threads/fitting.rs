use anyhow::{Result, anyhow};
use corra_proto::settings::{Change, Fitted, Models, fit};
use corra_proto::*;
use rusqlite::OptionalExtension;

use super::super::Hub;

struct Known {
    current: Option<String>,
    models: Vec<Choice>,
}

impl Hub {
    pub(crate) async fn reported_harness(&self, t: &Thread) -> Result<HarnessInfo> {
        let thread = t.id;
        let data: Option<String> = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'session' ORDER BY seq DESC LIMIT 1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await?;
        let reported = match data.map(|d| serde_json::from_str::<Event>(&d)) {
            Some(Ok(Event::Session { harness, .. })) => harness,
            _ => None,
        };
        Ok(HarnessInfo::of(t.agent).with_session(reported.as_deref()))
    }

    async fn known_models(&self, agent: AgentKind, thread: Option<ThreadId>) -> Known {
        let found = self
            .db
            .read(move |c| -> rusqlite::Result<(bool, Option<String>)> {
                if let Some(t) = thread {
                    let own = c
                        .query_row(
                            "SELECT data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'session' ORDER BY seq DESC LIMIT 1",
                            [t.to_string()],
                            |r| r.get(0),
                        )
                        .optional()?;
                    if own.is_some() {
                        return Ok((true, own));
                    }
                }
                let another = c
                    .query_row(
                        "SELECT data FROM events INDEXED BY events_by_kind WHERE kind = 'session' AND thread IN (SELECT id FROM threads WHERE agent = ?1 ORDER BY updated_at DESC LIMIT 20) ORDER BY ts DESC LIMIT 1",
                        [agent.as_str()],
                        |r| r.get(0),
                    )
                    .optional()?;
                Ok((false, another))
            })
            .await;
        let (own, session) = match found {
            Ok((own, data)) => (
                own,
                data.and_then(|d| serde_json::from_str::<Event>(&d).ok()),
            ),
            Err(e) => {
                tracing::warn!(
                    agent = agent.as_str(),
                    "couldn't read the agent's models: {e:#}"
                );
                (false, None)
            }
        };
        match session {
            Some(Event::Session { model, models, .. }) => Known {
                current: model.filter(|_| own),
                models,
            },
            _ => Known {
                current: None,
                models: vec![],
            },
        }
    }

    pub(crate) async fn fit_settings(
        &self,
        agent: AgentKind,
        wanted: &AgentSettings,
        from: AgentKind,
        thread: Option<ThreadId>,
    ) -> Result<Fitted> {
        let known = self.known_models(agent, thread).await;
        fit(
            &HarnessInfo::of(agent),
            wanted,
            &HarnessInfo::of(from),
            Models {
                current: known.current.as_deref(),
                list: &known.models,
            },
        )
        .map_err(|e| anyhow!("{e}"))
    }

    pub(crate) async fn unlisted_model(&self, agent: AgentKind, model: &str) -> Option<String> {
        let listed = self.known_models(agent, None).await.models;
        if listed.is_empty() || settings::model_of(Some(model), &listed).is_some() {
            return None;
        }
        let ids: Vec<&str> = listed.iter().map(|m| m.id.as_str()).collect();
        Some(format!(
            "{} doesn't list a model called {model}, so the thread may fail; it lists {}.",
            HarnessInfo::of(agent).name,
            ids.join(", ")
        ))
    }

    pub(crate) async fn fit_after(
        &self,
        agent: AgentKind,
        wanted: AgentSettings,
        carried: Vec<Change>,
        thread: Option<ThreadId>,
    ) -> Result<Fitted> {
        let own = self.fit_settings(agent, &wanted, agent, thread).await?;
        let mut fitted = Fitted {
            settings: wanted,
            changes: carried,
        }
        .then(own);
        let running = fitted.settings.model.clone();
        for c in &mut fitted.changes {
            if let Change::Model { to, .. } = c {
                to.clone_from(&running);
            }
        }
        Ok(fitted)
    }

    pub(crate) async fn tell_fitted(&self, thread: ThreadId, notices: &[String]) {
        for text in notices {
            self.hub_notice(thread, NoticeLevel::Info, text.clone())
                .await;
        }
    }

    pub(crate) async fn fit_change(
        &self,
        thread: ThreadId,
        change: &AgentSettings,
    ) -> Result<(AgentSettings, Vec<String>)> {
        let t = self
            .db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))?;
        let mut merged = t.settings.clone();
        merged.merge(change);
        let fitted = self
            .fit_settings(t.agent, &merged, t.agent, Some(thread))
            .await?;
        let mut out = change.clone();
        let differs = |a: &Option<String>, b: &Option<String>| b.is_some() && a != b;
        if differs(&t.settings.model, &fitted.settings.model) || change.model.is_some() {
            out.model = fitted.settings.model.clone();
        }
        if differs(&t.settings.effort, &fitted.settings.effort) || change.effort.is_some() {
            out.effort = fitted.settings.effort.clone();
        }
        if differs(
            &t.settings.permission_mode,
            &fitted.settings.permission_mode,
        ) || change.permission_mode.is_some()
        {
            out.permission_mode = fitted.settings.permission_mode.clone();
        }
        Ok((out, fitted.notices()))
    }

    pub(crate) async fn fit_pick(
        &self,
        agent: AgentKind,
        pick: &AgentSettings,
    ) -> Result<AgentSettings> {
        let fitted = self.fit_settings(agent, pick, agent, None).await?.settings;
        Ok(AgentSettings {
            model: pick.model.clone(),
            effort: pick.effort.as_ref().and(fitted.effort),
            permission_mode: pick.permission_mode.as_ref().and(fitted.permission_mode),
        })
    }
}
