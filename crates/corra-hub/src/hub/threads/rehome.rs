use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use corra_core::changes::{self, ChangeKind};
use corra_proto::reply::{Alike, Moved};
use corra_proto::*;
use futures_util::future::join_all;
use rusqlite::{Connection, OptionalExtension, params};

use super::lock_of;
use crate::hub::{Background, Hub};
use crate::session_files::saved_since_its_turn;

fn alike(c: &Connection, t: &Thread) -> rusqlite::Result<Option<(String, Vec<ThreadId>)>> {
    let repo: Option<String> = c
        .query_row(
            "SELECT repo FROM brought_from WHERE thread = ?1",
            [t.id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(repo) = repo else {
        return Ok(None);
    };
    let others = c
        .prepare(
            "SELECT t.id FROM brought_from b JOIN threads t ON t.id = b.thread
              WHERE b.repo = ?1 AND t.project = ?2 AND t.id != ?3 AND t.hidden_at IS NULL",
        )?
        .query_map(
            params![repo, t.project.to_string(), t.id.to_string()],
            |r| r.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let others = others.iter().filter_map(|id| id.parse().ok()).collect();
    Ok(Some((repo, others)))
}

impl Hub {
    pub async fn threads_alike(&self, thread: ThreadId) -> Result<Option<Alike>> {
        let t = self.moving_thread(thread).await?;
        Ok(self
            .db
            .read(move |c| alike(c, &t))
            .await?
            .filter(|(_, others)| !others.is_empty())
            .map(|(repo, others)| Alike {
                repo,
                others: u32::try_from(others.len()).unwrap_or(u32::MAX),
            }))
    }

    pub(in crate::hub) async fn moving_thread(&self, thread: ThreadId) -> Result<Thread> {
        self.db
            .thread(thread)
            .await?
            .ok_or_else(|| anyhow!("no such thread"))
    }

    pub async fn move_thread(
        self: &Arc<Self>,
        thread: ThreadId,
        project: ProjectId,
        with_alike: bool,
    ) -> Result<Moved> {
        let to = self
            .db
            .project(project)
            .await?
            .ok_or_else(|| anyhow!("no such project"))?;
        let t = self.moving_thread(thread).await?;
        if to.trusted || self.is_manager(&t).await? {
            bail!(
                "only the user makes a thread a manager or a manager a normal thread, in the app"
            );
        }
        let others = if with_alike {
            let t = t.clone();
            let found = self.db.read(move |c| alike(c, &t)).await?;
            found.map_or_else(Vec::new, |(_, others)| others)
        } else {
            vec![]
        };
        self.move_family(t, &to, None).await?;
        let mut done = Moved {
            moved: 1,
            stayed: 0,
            why: None,
        };
        for id in others {
            let went = match self.moving_thread(id).await {
                Ok(t) => self.move_family(t, &to, None).await,
                Err(e) => Err(e),
            };
            match went {
                Ok(()) => done.moved += 1,
                Err(e) => {
                    done.stayed += 1;
                    done.why.get_or_insert(format!("{e:#}"));
                }
            }
        }
        Ok(done)
    }

    async fn starter_in_its_project(&self, t: &Thread) -> Result<bool> {
        Ok(match t.started_by.filter(|_| t.nested) {
            Some(by) => self
                .db
                .thread(by)
                .await?
                .is_some_and(|by| by.project == t.project),
            None => false,
        })
    }

    pub(in crate::hub) async fn move_family(
        self: &Arc<Self>,
        t: Thread,
        to: &Project,
        rules: Option<String>,
    ) -> Result<()> {
        let from = t.project;
        if from == to.id {
            bail!("{} is already in {}", t.title, to.name);
        }
        if !to.trusted
            && self.starter_in_its_project(&t).await?
            && self.project_of(&t).await.is_ok()
        {
            bail!("a sub-thread moves with the thread that started it");
        }
        let mut family = if to.trusted {
            vec![]
        } else {
            self.db.nested_threads(t.id).await?
        };
        family.retain(|n| n.project == from);
        family.push(t);
        family.sort_by_key(|t| t.id);
        let mut held = vec![];
        for t in &family {
            held.push(lock_of(&self.sends, t.id).await);
        }
        for t in &family {
            self.may_leave(t).await?;
        }
        if let Some(machine) = to.default_machine
            && family.iter().any(Thread::is_open)
        {
            self.keep_apart(to.trusted, machine).await?;
        }
        for t in &family {
            self.close_term(t);
        }
        join_all(family.iter().map(|t| self.stop_and_save(t))).await;
        let ids: Vec<String> = family.iter().map(|t| t.id.to_string()).collect();
        let (project, machine) = (to.id.to_string(), to.default_machine.map(|m| m.to_string()));
        let cwd = Hub::project_cwd(to);
        let (moved, makes_manager) = (family.iter().map(|t| t.id).collect::<Vec<_>>(), to.trusted);
        let now = now_ms();
        let notes = self
            .db
            .write(move |tx| -> rusqlite::Result<_> {
                for id in &ids {
                    crate::worktrees::clean_later(tx, id, now)?;
                    tx.execute(
                        "UPDATE threads SET project = ?2, machine = ?3, cwd = ?4, worktree = NULL, branch = NULL,
                           cache_tokens = NULL, nested = nested AND NOT ?5, rules = ?6
                          WHERE id = ?1",
                        params![id, project, machine, cwd, makes_manager, rules],
                    )?;
                    changes::note(tx, ChangeKind::Thread, id)?;
                }
                crate::db::forget_empty_projects(tx)?;
                let mut notes = vec![];
                for id in moved {
                    notes.extend(crate::hub::news::out_of_reach(tx, id)?);
                }
                Ok(notes)
            })
            .await?;
        drop(held);
        self.send_news(notes);
        self.drop_empty_home(from).await?;
        for t in &family {
            crate::lifecycle::retire_thread_ephemeral(self, t.id).await;
            self.publish_thread(t.id).await;
        }
        Ok(())
    }

    async fn may_leave(&self, t: &Thread) -> Result<()> {
        self.refuse_while_busy(t.id).await?;
        if self.background(t.id) != Background::default() {
            bail!(
                "{} still has work running in the background; stop it or let it finish, then move it",
                t.title
            );
        }
        let (Some(id), Some(_)) = (t.machine, &t.session_id) else {
            return Ok(());
        };
        let Some(m) = self.db.machine(id).await? else {
            return Ok(());
        };
        let thread = t.id;
        if self.machine_gone(&m).await?
            || self
                .db
                .read(move |c| saved_since_its_turn(c, thread))
                .await?
        {
            return Ok(());
        }
        if self.runner_connected(id) {
            self.save_again(id).await;
            bail!(
                "{} is still being saved to the hub; try again in a moment",
                t.title
            );
        }
        bail!(
            "the newest part of {} is only on {}; move it once that machine is back",
            t.title,
            m.name
        );
    }
}
