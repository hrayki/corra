use std::sync::Arc;
use std::time::Duration;

use corra_proto::runner::RunnerRequest;
use corra_proto::*;
use rusqlite::OptionalExtension;
use serde::Deserialize;

use crate::hub::{Hub, title_from};

const OWN_TITLE_WAIT: Duration = Duration::from_secs(90);
const TITLING_FOR: Duration = Duration::from_secs(120);
const LONGEST: usize = 80;

struct Asking {
    id: ThreadId,
    machine: MachineId,
    own: AgentKind,
    seed: String,
    prompt: String,
}

impl Asking {
    fn prompt_text(input: &[InputPart]) -> Option<String> {
        let text = input
            .iter()
            .filter_map(|p| {
                if let InputPart::Text { text } = p {
                    Some(text.trim())
                } else {
                    None
                }
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        (!text.is_empty() && !text.starts_with('/')).then(|| text.chars().take(4000).collect())
    }

    fn fits(title: &str) -> bool {
        !title.is_empty() && title.chars().count() <= LONGEST
    }

    fn title_prompt(text: &str) -> String {
        format!(
            "Write a short title for a coding agent's thread, from the first message below, so its owner can find it again weeks later.\n\n\
             - 3 to 7 words, under 40 characters, in sentence case.\n\
             - Name what it's about and what the person wants, not how the agent should work.\n\
             - Don't say the work is done, and don't copy the start of the message.\n\
             - Reply with the title alone: no quotes, no full stop.\n\n\
             <message>\n{text}\n</message>"
        )
    }

    fn ladder(agent: AgentKind) -> Vec<AgentKind> {
        std::iter::once(agent)
            .chain(AgentKind::ALL.into_iter().filter(|a| *a != agent))
            .filter(|a| HarnessInfo::of(*a).title_model.is_some())
            .collect()
    }
}

#[derive(Deserialize)]
struct Titled {
    title: String,
    models: Vec<ModelUsage>,
}

impl Hub {
    async fn placeholder(&self, thread: ThreadId) -> Option<String> {
        let first: Option<String> = self
            .db
            .read(move |c| {
                c.query_row(
                    "SELECT data FROM events INDEXED BY events_by_kind WHERE thread = ?1 AND kind = 'turn_started' ORDER BY seq LIMIT 1",
                    [thread.to_string()],
                    |r| r.get(0),
                )
                .optional()
            })
            .await
            .ok()
            .flatten();
        let Event::TurnStarted { input, .. } = serde_json::from_str(&first?).ok()? else {
            return None;
        };
        Some(title_from(&input))
    }

    pub(crate) async fn unstarted(&self, thread: ThreadId, first: &[InputPart]) -> bool {
        matches!(
            self.db.thread(thread).await,
            Ok(Some(t)) if t.last_seq == 0 && (t.title == title_from(&[]) || t.title == title_from(first))
        )
    }

    pub(crate) async fn title_from_first(&self, thread: ThreadId, input: &[InputPart]) {
        self.retitle(thread, title_from(&[]), title_from(input))
            .await;
    }

    async fn untitled(&self, thread: ThreadId, seed: &str) -> bool {
        matches!(self.db.thread(thread).await, Ok(Some(t)) if t.title == seed)
    }

    async fn retitle(&self, thread: ThreadId, seed: String, title: String) -> bool {
        let named = self
            .db
            .modify_thread(thread, move |t| {
                if t.title != seed {
                    return false;
                }
                t.title = title;
                true
            })
            .await;
        match named {
            Ok(Some(t)) => {
                self.publish_thread(&t);
                true
            }
            Ok(None) => false,
            Err(e) => {
                tracing::warn!(%thread, "couldn't name the thread: {e:#}");
                false
            }
        }
    }

    pub(crate) async fn agent_titled(&self, thread: ThreadId, title: String) {
        let title = title.trim().to_string();
        if Asking::fits(&title)
            && let Some(seed) = self.placeholder(thread).await
        {
            self.retitle(thread, seed, title).await;
        }
    }

    pub(crate) async fn name_thread(self: &Arc<Self>, id: ThreadId, input: &[InputPart]) {
        let Some(text) = Asking::prompt_text(input) else {
            return;
        };
        let Ok(Some(t)) = self.db.thread(id).await else {
            return;
        };
        let Some(machine) = t.machine else {
            return;
        };
        let seed = title_from(input);
        if HarnessInfo::of(t.agent).titles_itself {
            tokio::time::sleep(OWN_TITLE_WAIT).await;
            if !self.untitled(id, &seed).await {
                return;
            }
        }
        let asking = Asking {
            id,
            machine,
            own: t.agent,
            seed,
            prompt: Asking::title_prompt(&text),
        };
        for agent in Asking::ladder(t.agent) {
            if self.title_with(&asking, agent).await {
                return;
            }
        }
    }

    async fn ready(
        &self,
        agent: AgentKind,
        own: AgentKind,
        machine: MachineId,
    ) -> Option<Vec<(String, String)>> {
        let env = self.agent_env_for_machine(agent, machine).await.ok()?;
        if agent == own || !env.is_empty() {
            return Some(env);
        }
        let m = self.db.machine(machine).await.ok().flatten()?;
        (self.paired(&m) && !m.use_hub_logins).then_some(env)
    }

    async fn title_with(self: &Arc<Self>, a: &Asking, agent: AgentKind) -> bool {
        let Some(env) = self.ready(agent, a.own, a.machine).await else {
            return false;
        };
        let id = a.id;
        let asked = self
            .runner_request_timeout(
                a.machine,
                RunnerRequest::Title {
                    agent,
                    prompt: a.prompt.clone(),
                    env,
                },
                TITLING_FOR,
            )
            .await
            .and_then(|v| Ok(serde_json::from_value::<Titled>(v)?));
        let titled = match asked {
            Ok(t) => t,
            Err(e) => {
                tracing::info!(%id, "no title from {}: {e:#}", agent.name());
                return false;
            }
        };
        self.count_title(id, agent, titled.models).await;
        let title = titled.title.trim().to_string();
        if !Asking::fits(&title) {
            return false;
        }
        self.retitle(id, a.seed.clone(), title).await;
        true
    }

    async fn count_title(&self, thread: ThreadId, agent: AgentKind, models: Vec<ModelUsage>) {
        let at = now_ms();
        let counted = self
            .db
            .write(move |c| crate::usage_stats::record_aside(c, thread, at, agent, &models))
            .await;
        if let Err(e) = counted {
            tracing::warn!(%thread, "couldn't count the title's usage: {e:#}");
        }
    }
}
