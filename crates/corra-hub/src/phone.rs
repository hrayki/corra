use std::sync::LazyLock;
use std::time::Duration;

use axum::body::Body;
use futures_util::StreamExt;

use anyhow::{Result, anyhow, bail};
use corra_proto::app::{HubSettings, HubToApp};
use corra_proto::runner::{HubMsg, RunnerRequest};
use corra_proto::*;
use serde_json::{Value, json};

use crate::db::{NewMachine, PhoneHolder};
use crate::hub::{Hub, HubRef, Outbound, hash_token, new_token};

const PROVIDER: &str = "agent37";
const KIND: &str = "android";
const BOOT_WAIT: Duration = Duration::from_secs(900);
const MAX_APK_BYTES: u64 = 500 * 1024 * 1024;

static STARTING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

fn enabled(hub: &Hub) -> Result<()> {
    if !hub.settings().phone {
        bail!("The phone is off. Turn it on in Settings, under Machines.");
    }
    Ok(())
}

fn still_starting(hub: &Hub, generation: u64) -> Result<()> {
    if hub.phone_generation() != generation {
        bail!("The phone changed while it was starting.");
    }
    enabled(hub)
}

async fn ensure_free(hub: &Hub) -> Result<()> {
    if let (Some(thread), _) = holder_state(hub).await {
        bail!("The phone is held by thread {thread}; take it over in the Phone panel.");
    }
    Ok(())
}

async fn holder_state(hub: &Hub) -> (Option<ThreadId>, bool) {
    let (holder, user) = hub.db().phone_holder().await.unwrap_or_else(|e| {
        tracing::warn!("couldn't read who holds the phone: {e:#}");
        (None, false)
    });
    if user {
        return (None, true);
    }
    let Some(thread) = holder else {
        return (None, false);
    };
    let live = match hub.db().thread(thread).await {
        Ok(Some(t)) => {
            t.hidden_at.is_none()
                && (matches!(
                    t.status,
                    ThreadStatus::Running | ThreadStatus::Starting | ThreadStatus::Waiting
                ) || hub.db().open_turn(thread).await.ok().flatten().is_some())
        }
        _ => false,
    };
    if live {
        return (Some(thread), false);
    }
    start_idle_clock(hub).await;
    match hub.db().release_stale_phone(thread).await {
        Ok(true) => hub.close_tunnels(crate::tunnels::tunnels().release_thread(thread)),
        Ok(false) => {}
        Err(e) => tracing::warn!(%thread, "couldn't release a stale phone holder: {e:#}"),
    }
    (None, false)
}

pub(crate) async fn held_by_thread(hub: &Hub) -> bool {
    holder_state(hub).await.0.is_some()
}

pub async fn status(hub: &Hub) -> PhoneStatus {
    let settings = hub.settings();
    let machine = hub.db().phone_machine().await.ok().flatten().map(|m| m.id);
    let (holder, user) = if settings.phone {
        holder_state(hub).await
    } else {
        (None, false)
    };
    PhoneStatus {
        enabled: settings.phone,
        user,
        machine,
        holder,
        provider: PROVIDER.into(),
        sizes: corra_proto::app::phone_sizes(),
        error: hub.phone_error.lock().unwrap().clone(),
    }
}

async fn publish_status(hub: &Hub) {
    let status = status(hub).await;
    hub.publish(Outbound::All(HubToApp::PhoneStatus { status }));
}

async fn start_idle_clock(hub: &Hub) {
    if let Ok(Some(m)) = hub.db().phone_machine().await {
        hub.touch_machine(m.id);
    }
}

async fn release_holder(hub: &Hub, thread: ThreadId) {
    match hub.db().release_phone(thread).await {
        Ok(true) => {
            hub.close_tunnels(crate::tunnels::tunnels().release_thread(thread));
            publish_status(hub).await;
        }
        Ok(false) => {}
        Err(e) => tracing::warn!(%thread, "couldn't release the phone: {e:#}"),
    }
}

pub async fn turn_ended(hub: &Hub, thread: ThreadId) {
    if matches!(hub.db().phone_holder().await, Ok((Some(holder), _)) if holder == thread) {
        start_idle_clock(hub).await;
        release_holder(hub, thread).await;
    }
}

fn held_error(title: &str, holder: PhoneHolder) -> anyhow::Error {
    match holder {
        PhoneHolder::Thread(other) => anyhow!(
            "The phone is held by thread \"{title}\" ({other}). Wait for its turn to end, or take it over in the Phone panel."
        ),
        PhoneHolder::User => anyhow!(
            "The phone is held by you in the Phone panel. Let it go there before a thread uses it."
        ),
    }
}

async fn acquire(hub: &HubRef, thread: ThreadId) -> Result<()> {
    enabled(hub)?;
    let previous = hub
        .db()
        .phone_holder()
        .await
        .ok()
        .and_then(|(holder, user)| (!user).then_some(holder).flatten());
    match hub.db().claim_phone(thread).await? {
        Ok(()) => {
            if let Some(old) = previous.filter(|old| *old != thread) {
                hub.close_tunnels(crate::tunnels::tunnels().release_thread(old));
            }
            publish_status(hub).await;
            Ok(())
        }
        Err(holder) => {
            let title = match &holder {
                PhoneHolder::Thread(other) => hub
                    .db()
                    .thread(*other)
                    .await?
                    .map(|t| t.title)
                    .unwrap_or_else(|| other.to_string()),
                PhoneHolder::User => "you".into(),
            };
            Err(held_error(&title, holder))
        }
    }
}

async fn cleanup_phone_machine(hub: &HubRef, id: MachineId) {
    if let Ok(Some(m)) = hub.db().machine(id).await
        && !matches!(
            m.status,
            MachineStatus::Destroyed | MachineStatus::Destroying
        )
        && let Err(e) = crate::lifecycle::delete_machine(hub, id).await
    {
        tracing::warn!(machine = %m.name, "couldn't delete a phone machine that was cancelled: {e:#}");
    }
}

fn wanted_size(hub: &Hub) -> String {
    let wanted = hub.settings().phone_size;
    if corra_proto::app::phone_size_ok(&wanted) {
        wanted
    } else {
        "4x8".into()
    }
}

async fn create_phone_machine(hub: &HubRef, generation: u64) -> Result<MachineId> {
    still_starting(hub, generation)?;
    let size = wanted_size(hub);
    let m = hub
        .db()
        .insert_machine(NewMachine {
            name: format!("corra-phone-{}", &new_id().simple().to_string()[26..]),
            provider: PROVIDER.into(),
            project: None,
            size,
            disk_gb: None,
            token_hash: hash_token(&new_token("cm")),
            provider_ref: None,
            status: MachineStatus::Creating,
            kind: Some(KIND.into()),
        })
        .await?;
    if let Err(e) = still_starting(hub, generation) {
        cleanup_phone_machine(hub, m.id).await;
        publish_status(hub).await;
        return Err(e);
    }
    publish_status(hub).await;
    let id = match hub.providers().start_machine(hub, &m).await {
        Ok(id) => id,
        Err(e) => {
            if hub.phone_generation() != generation {
                cleanup_phone_machine(hub, m.id).await;
                publish_status(hub).await;
            }
            return Err(e);
        }
    };
    if let Err(e) = still_starting(hub, generation) {
        cleanup_phone_machine(hub, id).await;
        publish_status(hub).await;
        return Err(e);
    }
    Ok(id)
}

async fn start_existing_phone(hub: &HubRef, m: &Machine) -> Result<Option<MachineId>> {
    if hub.machine_gone(m).await? {
        crate::lifecycle::delete_machine(hub, m.id).await?;
        return Ok(None);
    }
    if m.status == MachineStatus::Connected
        && hub.runner_connected(m.id)
        && !hub.providers().is_starting(m.id)
    {
        return Ok(Some(m.id));
    }
    let size = wanted_size(hub);
    let m = if m.status == MachineStatus::Asleep && m.size != size {
        hub.db()
            .set_machine_kind_size(m.id, KIND, &size, m.disk_gb)
            .await?;
        &Machine { size, ..m.clone() }
    } else {
        m
    };
    match hub.providers().start_machine(hub, m).await {
        Ok(id) => Ok(Some(id)),
        Err(e) => {
            let still = hub.db().machine(m.id).await.ok().flatten();
            if let Some(x) = &still
                && !hub.machine_gone(x).await?
            {
                return Err(e);
            }
            if let Some(still) = still
                && still.status != MachineStatus::Destroyed
                && let Err(cleanup) = crate::lifecycle::delete_machine(hub, still.id).await
            {
                tracing::warn!(machine = %still.name, "couldn't delete an old phone machine: {cleanup:#}");
            }
            Ok(None)
        }
    }
}

async fn boot_phone(
    hub: &HubRef,
    id: MachineId,
    generation: u64,
    fresh: bool,
) -> Result<MachineId> {
    let booted = match still_starting(hub, generation) {
        Ok(()) => boot(hub, id, generation).await,
        Err(e) => Err(e),
    };
    let stopped = still_starting(hub, generation).is_err();
    let keep = if stopped {
        !fresh && enabled(hub).is_ok()
    } else {
        hub.runner_behind(id)
    };
    if booted.is_err() && !keep {
        cleanup_phone_machine(hub, id).await;
    }
    publish_status(hub).await;
    booted.map(|()| id)
}

pub async fn up(hub: &HubRef) -> Result<MachineId> {
    let generation = hub.phone_generation();
    up_at(hub, generation).await
}

pub(crate) async fn up_at(hub: &HubRef, generation: u64) -> Result<MachineId> {
    still_starting(hub, generation)?;
    let _guard = STARTING.lock().await;
    still_starting(hub, generation)?;
    if let Some(m) = hub.db().phone_machine().await?
        && let Some(id) = start_existing_phone(hub, &m).await?
    {
        return boot_phone(hub, id, generation, false).await;
    }
    still_starting(hub, generation)?;
    let id = create_phone_machine(hub, generation).await?;
    boot_phone(hub, id, generation, true).await
}

async fn boot(hub: &Hub, machine: MachineId, generation: u64) -> Result<()> {
    if hub.runner_behind(machine) {
        bail!("The phone's runner is updating; try again in a moment.");
    }
    let mut changed = hub.subscribe_phone_generation();
    let request = hub.runner_request_timeout(
        machine,
        RunnerRequest::Phone {
            action: PhoneOp::Boot,
        },
        BOOT_WAIT,
    );
    tokio::pin!(request);
    loop {
        tokio::select! {
            r = &mut request => {
                r?;
                return Ok(());
            }
            result = changed.changed() => {
                if result.is_ok() && *changed.borrow() == generation {
                    continue;
                }
                still_starting(hub, generation)?;
                bail!("The phone changed while it was starting.");
            }
        }
    }
}

async fn act(hub: &Hub, machine: MachineId, action: PhoneOp) -> Result<Value> {
    if hub.runner_behind(machine) {
        bail!("The phone's runner is updating; try again in a moment.");
    }
    let wait = if matches!(
        action,
        PhoneOp::Boot | PhoneOp::Stream | PhoneOp::Install { .. }
    ) {
        BOOT_WAIT
    } else {
        Duration::from_secs(90)
    };
    hub.runner_request_timeout(machine, RunnerRequest::Phone { action }, wait)
        .await
}

pub async fn down(hub: &HubRef) -> Result<()> {
    hub.bump_phone_generation();
    hub.clear_phone_panels();
    let _guard = STARTING.lock().await;
    if let Some(m) = hub.db().phone_machine().await?
        && !matches!(
            m.status,
            MachineStatus::Asleep | MachineStatus::Destroyed | MachineStatus::Destroying
        )
    {
        crate::lifecycle::sleep_machine(
            hub,
            m.id,
            "The phone was put to sleep. It wakes when a thread starts it or the Phone panel opens.",
        )
        .await?;
    }
    hub.close_tunnels(crate::tunnels::tunnels().reset());
    if let Err(e) = hub.db().clear_phone_holder().await {
        tracing::warn!("couldn't release the phone: {e:#}");
    }
    publish_status(hub).await;
    Ok(())
}

pub async fn settings_changed(
    hub: &HubRef,
    before: &HubSettings,
    after: &HubSettings,
) -> Result<()> {
    if before.phone == after.phone {
        return Ok(());
    }
    if after.phone {
        publish_status(hub).await;
        return Ok(());
    }
    hub.bump_phone_generation();
    hub.clear_phone_panels();
    hub.close_tunnels(crate::tunnels::tunnels().reset());
    if let Err(e) = hub.db().clear_phone_holder().await {
        tracing::warn!("couldn't release the phone: {e:#}");
    }
    if let Some(m) = hub.db().phone_machine().await? {
        crate::lifecycle::delete_machine(hub, m.id).await?;
    }
    publish_status(hub).await;
    Ok(())
}

pub async fn reconcile(hub: &HubRef) -> Result<()> {
    if hub.settings().phone {
        return Ok(());
    }
    let _guard = STARTING.lock().await;
    if hub.settings().phone {
        return Ok(());
    }
    hub.clear_phone_panels();
    hub.close_tunnels(crate::tunnels::tunnels().reset());
    if let Err(e) = hub.db().clear_phone_holder().await {
        tracing::warn!("couldn't release the phone: {e:#}");
    }
    if let Some(m) = hub.db().phone_machine().await?
        && !hub.settings().phone
    {
        crate::lifecycle::delete_machine(hub, m.id).await?;
    }
    publish_status(hub).await;
    Ok(())
}

impl Hub {
    pub(crate) async fn accepts_phone_frames(&self, machine: MachineId) -> bool {
        self.settings().phone
            && self
                .db()
                .phone_machine()
                .await
                .ok()
                .flatten()
                .is_some_and(|m| m.id == machine && m.status == MachineStatus::Connected)
    }
}

pub fn video(hub: &Hub, machine: MachineId, width: u32, height: u32) {
    hub.publish(Outbound::PhonePanels(HubToApp::PhoneVideo {
        machine,
        width,
        height,
    }));
}

pub fn frame(hub: &Hub, machine: MachineId, data: String, config: bool, key: bool) {
    hub.publish(Outbound::PhonePanels(HubToApp::PhoneFrame {
        machine,
        data,
        config,
        key,
    }));
}

pub async fn panel_status(hub: &HubRef) -> PhoneStatus {
    status(hub).await
}

async fn open_panel(hub: &HubRef, viewer: Option<u64>) -> PhoneStatus {
    let current = status(hub).await;
    if !current.enabled {
        return current;
    }
    hub.phone_panel_open(viewer);
    let hub = hub.clone();
    if let Some(id) = current.machine
        && hub.runner_connected(id)
    {
        let streaming = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = act(&streaming, id, PhoneOp::Stream).await {
                tracing::warn!("couldn't start the phone's live screen: {e:#}");
            }
        });
    } else {
        let generation = hub.phone_generation();
        hub.phone_error.lock().unwrap().take();
        tokio::spawn(async move {
            if let Err(e) = up_at(&hub, generation).await {
                tracing::warn!("the phone didn't wake for its panel: {e:#}");
                if still_starting(&hub, generation).is_ok() {
                    *hub.phone_error.lock().unwrap() = Some(format!("{e:#}"));
                    publish_status(&hub).await;
                }
            }
        });
    }
    PhoneStatus {
        error: None,
        ..current
    }
}

async fn stop_panel(hub: &HubRef) {
    if let Ok(Some(m)) = hub.db().phone_machine().await {
        hub.touch_machine(m.id);
        if hub.runner_connected(m.id)
            && !hub.runner_behind(m.id)
            && let Err(e) = hub.send_runner_pub(m.id, HubMsg::PhoneStop)
        {
            tracing::debug!("couldn't stop the phone's live screen: {e:#}");
        }
    }
}

pub async fn panel_open(hub: &HubRef) -> PhoneStatus {
    open_panel(hub, None).await
}

pub(crate) async fn panel_open_for(hub: &HubRef, client: u64) -> PhoneStatus {
    open_panel(hub, Some(client)).await
}

pub async fn panel_close(hub: &HubRef) -> PhoneStatus {
    if hub.phone_panel_close(None) {
        stop_panel(hub).await;
    }
    status(hub).await
}

pub(crate) async fn panel_close_for(hub: &HubRef, client: u64) -> PhoneStatus {
    if hub.phone_panel_close(Some(client)) {
        stop_panel(hub).await;
    }
    status(hub).await
}

pub(crate) async fn panel_client_gone(hub: &HubRef, client: u64) {
    if hub.phone_panel_leave(client) {
        stop_panel(hub).await;
    }
}

pub async fn panel_input(hub: &HubRef, input: PhoneInput) -> Result<()> {
    enabled(hub)?;
    ensure_free(hub).await?;
    let Some(m) = hub.db().phone_machine().await? else {
        return Ok(());
    };
    if !hub.runner_connected(m.id) || hub.runner_behind(m.id) {
        return Ok(());
    }
    hub.touch_machine(m.id);
    hub.send_runner_pub(m.id, HubMsg::PhoneInput { input })?;
    Ok(())
}

pub async fn panel_action(hub: &HubRef, action: PhoneOp) -> Result<Value> {
    let interactive = match &action {
        PhoneOp::Shot | PhoneOp::Ui => false,
        PhoneOp::Tap { .. }
        | PhoneOp::TapText { .. }
        | PhoneOp::Swipe { .. }
        | PhoneOp::Text { .. }
        | PhoneOp::Key { .. } => true,
        PhoneOp::Setup
        | PhoneOp::Boot
        | PhoneOp::Stream
        | PhoneOp::Shell { .. }
        | PhoneOp::Install { .. }
        | PhoneOp::Forward { .. } => bail!("that isn't a Phone panel action"),
    };
    enabled(hub)?;
    if interactive {
        ensure_free(hub).await?;
    }
    let Some(m) = hub.db().phone_machine().await? else {
        bail!("The phone is asleep.");
    };
    if m.status != MachineStatus::Connected || !hub.runner_connected(m.id) {
        bail!("The phone is asleep.");
    }
    if interactive {
        hub.touch_machine(m.id);
    }
    act(hub, m.id, action).await
}

pub async fn take_over(hub: &HubRef) -> PhoneStatus {
    let (_, user) = hub.db().phone_holder().await.unwrap_or((None, false));
    let result = if user {
        hub.db().clear_phone_holder().await
    } else {
        hub.db().take_over_phone().await
    };
    match result {
        Ok(()) => hub.close_tunnels(crate::tunnels::tunnels().reset()),
        Err(e) => tracing::warn!("couldn't change who holds the phone: {e:#}"),
    }
    let current = status(hub).await;
    hub.publish(Outbound::All(HubToApp::PhoneStatus {
        status: current.clone(),
    }));
    current
}

fn tool(action: &str, description: &str, props: Value, required: &[&str]) -> ToolDef {
    ToolDef {
        action: action.into(),
        description: description.into(),
        input_schema: json!({ "type": "object", "properties": props, "required": required }),
    }
}

const TOOLS: &[&str] = &[
    "phone.start",
    "phone.stop",
    "phone.screenshot",
    "phone.ui",
    "phone.tap",
    "phone.swipe",
    "phone.type",
    "phone.key",
    "phone.install",
    "phone.forward",
];

pub fn is_tool(action: &str) -> bool {
    TOOLS.contains(&action)
}

pub fn defs(hub: &Hub) -> Vec<ToolDef> {
    if !hub.settings().phone {
        return vec![];
    }
    let x = json!({ "type": "integer", "description": "In screenshot pixels." });
    let keys = json!({
        "type": "string",
        "enum": ["back", "home", "recents", "enter", "backspace", "tab", "escape", "up", "down", "left", "right", "menu", "power"]
    });
    vec![
        tool(
            "phone.start",
            "Wake the Android phone, or make it on first use, and wait until it is ready. This thread holds the one hub-wide phone until its turn ends; another thread's phone call is refused while it does.",
            json!({}),
            &[],
        ),
        tool(
            "phone.stop",
            "Put the Android phone to sleep and let other threads use it. Its apps and data stay on its disk.",
            json!({}),
            &[],
        ),
        tool(
            "phone.screenshot",
            "Take a screenshot of the phone. Points in the other phone tools are in this image's pixels.",
            json!({}),
            &[],
        ),
        tool(
            "phone.ui",
            "List what is on the phone's screen: each element's centre, kind and text, with * for tappable ones.",
            json!({}),
            &[],
        ),
        tool(
            "phone.tap",
            "Tap the phone's screen: a point, or the element whose text is, or else contains, the text given.",
            json!({
                "x": x, "y": x,
                "text": { "type": "string", "description": "Tap the element with this text instead of a point." },
                "index": { "type": "integer", "description": "Which match to tap when several have the text, from 0." }
            }),
            &[],
        ),
        tool(
            "phone.swipe",
            "Swipe on the phone from one point to another. Swiping up scrolls down.",
            json!({
                "x1": x, "y1": x, "x2": x, "y2": x,
                "ms": { "type": "integer", "description": "How long the swipe takes. Defaults to 300." }
            }),
            &["x1", "y1", "x2", "y2"],
        ),
        tool(
            "phone.type",
            "Type text into the field that has focus on the phone.",
            json!({ "text": { "type": "string" } }),
            &["text"],
        ),
        tool(
            "phone.key",
            "Press a key on the phone, like back, home, enter or power.",
            json!({ "key": keys }),
            &["key"],
        ),
        tool(
            "phone.install",
            "Install an Android app on the phone from APK files on this thread's machine. Pass several paths for a split app.",
            json!({ "paths": { "type": "array", "items": { "type": "string" }, "description": "The APK's path; several paths for a split app." } }),
            &["paths"],
        ),
        tool(
            "phone.forward",
            "Make the phone's localhost:PORT reach this thread's machine's localhost:PORT, so an app on the phone can use a dev server running here. It lasts until this turn ends or the phone is stopped; forwarding the port again points it at the machine that asked last.",
            json!({ "port": { "type": "integer", "description": "The port, same on both sides." } }),
            &["port"],
        ),
    ]
}

fn int(input: &Value, key: &str) -> Result<u32> {
    input[key]
        .as_u64()
        .map(|v| v as u32)
        .ok_or_else(|| anyhow!("{key} is required"))
}

fn port(input: &Value) -> Result<u16> {
    input["port"]
        .as_u64()
        .filter(|p| (1024..=65535).contains(p) && *p != 5037)
        .map(|p| p as u16)
        .ok_or_else(|| anyhow!("port must be a number from 1024 to 65535, other than 5037"))
}

fn limited_body(body: Body, max: u64, name: String) -> Body {
    let stream = futures_util::stream::unfold(
        (body.into_data_stream(), 0u64),
        move |(mut stream, total)| {
            let name = name.clone();
            async move {
                match stream.next().await {
                    Some(Ok(bytes)) => {
                        let next = total.saturating_add(bytes.len() as u64);
                        if next > max {
                            Some((
                                Err(std::io::Error::other(format!(
                                    "{name} is over {} MB",
                                    max >> 20
                                ))),
                                (stream, next),
                            ))
                        } else {
                            Some((Ok(bytes), (stream, next)))
                        }
                    }
                    Some(Err(e)) => {
                        Some((Err(std::io::Error::other(format!("{e}"))), (stream, total)))
                    }
                    None => None,
                }
            }
        },
    );
    Body::from_stream(stream)
}

async fn install(hub: &HubRef, phone: MachineId, thread: ThreadId, input: &Value) -> Result<Value> {
    let paths: Vec<String> = input["paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(String::from))
        .collect();
    if paths.is_empty() {
        bail!("paths is required");
    }
    for path in &paths {
        if !path.trim().ends_with(".apk") {
            bail!("phone.install only installs .apk files: {path} isn't one");
        }
    }
    let mut staged = vec![];
    for path in paths {
        let (meta, body) = crate::downloads::fetch(hub, thread, &path).await?;
        if !meta.filename.ends_with(".apk") || meta.content_type == "application/zip" {
            bail!("{path} isn't a regular .apk file");
        }
        if meta.content_length.is_some_and(|len| len > MAX_APK_BYTES) {
            bail!("{} is over 500 MB", meta.filename);
        }
        let body = limited_body(body, MAX_APK_BYTES, meta.filename.clone());
        let landed = hub.pass_upload(phone, thread, meta.filename, body).await?;
        staged.push(landed.path);
    }
    act(hub, phone, PhoneOp::Install { paths: staged }).await
}

async fn tap(hub: &Hub, machine: MachineId, input: &Value) -> Result<Value> {
    let op = match input["text"].as_str() {
        Some(text) => PhoneOp::TapText {
            text: text.to_string(),
            index: input["index"].as_u64().unwrap_or(0) as u32,
        },
        None => PhoneOp::Tap {
            x: int(input, "x")?,
            y: int(input, "y")?,
        },
    };
    let v = act(hub, machine, op).await?;
    Ok(if v.is_null() { json!("Tapped.") } else { v })
}

async fn act_tool(
    hub: &HubRef,
    machine: MachineId,
    thread: ThreadId,
    caller: MachineId,
    action: &str,
    input: Value,
) -> Result<Value> {
    match action {
        "phone.screenshot" => act(hub, machine, PhoneOp::Shot).await,
        "phone.ui" => act(hub, machine, PhoneOp::Ui).await,
        "phone.tap" => tap(hub, machine, &input).await,
        "phone.swipe" => {
            act(
                hub,
                machine,
                PhoneOp::Swipe {
                    x1: int(&input, "x1")?,
                    y1: int(&input, "y1")?,
                    x2: int(&input, "x2")?,
                    y2: int(&input, "y2")?,
                    ms: input["ms"].as_u64().map(|v| v as u32),
                },
            )
            .await?;
            Ok(json!("Swiped."))
        }
        "phone.type" => {
            let text = input["text"]
                .as_str()
                .ok_or_else(|| anyhow!("text is required"))?;
            act(
                hub,
                machine,
                PhoneOp::Text {
                    text: text.to_string(),
                },
            )
            .await?;
            Ok(json!("Typed."))
        }
        "phone.key" => {
            let key = input["key"]
                .as_str()
                .ok_or_else(|| anyhow!("key is required"))?;
            act(
                hub,
                machine,
                PhoneOp::Key {
                    key: key.to_string(),
                },
            )
            .await?;
            Ok(json!("Pressed."))
        }
        "phone.install" => install(hub, machine, thread, &input).await,
        "phone.forward" => {
            if hub.runner_behind(caller) {
                bail!(
                    "This machine's runner is older than the hub and updates once no thread here is in a turn. phone.forward works after that; retrying during this turn won't help."
                );
            }
            let port = port(&input)?;
            act(hub, machine, PhoneOp::Forward { port }).await?;
            let closed = crate::tunnels::tunnels().forward(machine, port, caller, thread);
            hub.close_tunnels(closed);
            Ok(json!(format!(
                "The phone's localhost:{port} now reaches this machine's localhost:{port}."
            )))
        }
        other => bail!("unknown tool {other}"),
    }
}

pub async fn run(
    hub: &HubRef,
    caller: MachineId,
    thread: ThreadId,
    action: &str,
    input: Value,
) -> Result<Value> {
    enabled(hub)?;
    acquire(hub, thread).await?;
    if action == "phone.stop" {
        down(hub).await?;
        return Ok(json!("The phone is asleep."));
    }
    let machine = match up(hub).await {
        Ok(m) => m,
        Err(e) => {
            if action == "phone.start" {
                release_holder(hub, thread).await;
            }
            return Err(e);
        }
    };
    hub.touch_machine(machine);
    if action == "phone.start" {
        return Ok(json!("The phone is ready."));
    }
    act_tool(hub, machine, thread, caller, action, input).await
}
