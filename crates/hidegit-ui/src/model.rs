//! hideGit, kept running inside GPUI.
//!
//! `hidegit-app` says what the application is and what it wants done; this does
//! it. Every view holds the one [`Model`], reads [`Model::state`] and answers a
//! click with [`Model::send`].
//!
//! Two executors are involved. The streams a [`Task`] is made of need tokio —
//! `spawn_blocking`, its timers and the forge client all do — while the state may
//! only be touched on GPUI's own thread. So tokio polls every stream, one channel
//! carries what comes out, and a single loop on GPUI's side feeds it to `update`
//! in the order it arrived.

use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{
    AppContext as _, ClipboardItem, Context, FocusHandle, PathPromptOptions, Subscription,
    WeakFocusHandle, Window,
};
use hidegit_app::running::Running;
use hidegit_app::state::App;
use hidegit_app::task::{Item, UiRequest};
use hidegit_app::updates::UpdateMessage;
use hidegit_app::{Hidegit, Message, RepoMessage, Task, watcher};
use tokio::task::AbortHandle;

/// Writes down what outlives the session: settings, recent repositories, where
/// the dividers are.
///
/// Told about every message before and after it is acted on. The files are the
/// binary's, which is why this is asked for and not done here.
pub trait Keeper {
    /// `message` is about to be acted on.
    fn notice(&mut self, message: &Message);
    /// It was, and `app` is the result.
    fn keep(&mut self, app: &mut App);
    /// The window has stopped somewhere new.
    fn moved(&mut self, to: Placement, app: &App);
    /// hideGit ends, as it was asked to.
    fn ended(&mut self);
}

/// Where a window is.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub width: f32,
    pub height: f32,
    /// From the top left corner of its display. `None` to centre it.
    pub origin: Option<(f32, f32)>,
    /// Which display, by the name the system keeps for it.
    pub display: Option<String>,
}

/// How long a window has to stay put before where it is is written down. A drag
/// reports every frame. Leaving does not wait.
const SETTLED: Duration = Duration::from_millis(500);

/// The application, and everything it has going on.
pub struct Model {
    state: Hidegit,
    keeper: Option<Box<dyn Keeper>>,
    /// Nothing is carried out without it: see [`Model::fixed`].
    live: Option<Live>,
    fields: Fields,
    #[cfg(any(test, feature = "fixtures"))]
    sent: Vec<Message>,
    _activation: Option<Subscription>,
    /// Watches the window move, and waits for it to stop.
    _bounds: Option<Subscription>,
    /// Where it has got to, until that is written down.
    moved: Option<Placement>,
    settling: Option<gpui::Task<()>>,
}

impl std::fmt::Debug for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Model")
            .field("live", &self.live.is_some())
            .finish_non_exhaustive()
    }
}

/// The list of pull requests has to open, which the bar does.
#[derive(Debug)]
pub struct PullRequestsWanted;

impl gpui::EventEmitter<PullRequestsWanted> for Model {}

struct Live {
    runtime: Runtime,
    /// Where every stream's items go, to be read on GPUI's thread.
    items: mpsc::UnboundedSender<Item<Message>>,
    running: Vec<(Running, Job)>,
    _inbox: gpui::Task<()>,
}

/// Something from [`Hidegit::running`], stopped by dropping it.
struct Job(Option<AbortHandle>);

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(job) = &self.0 {
            job.abort();
        }
    }
}

/// tokio, which is not waited for on the way out.
///
/// Dropping a runtime blocks until its blocking tasks return, and one of them may
/// be a `git fetch` on a network that has gone quiet. Quitting is not the moment
/// to find out how long that takes.
struct Runtime(Option<tokio::runtime::Runtime>);

impl Runtime {
    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
        let runtime = self.0.as_ref().expect("taken only when dropped");
        runtime.spawn(work).abort_handle()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

/// The text fields on screen, by the name `update` knows them by.
#[derive(Default)]
struct Fields {
    known: HashMap<&'static str, WeakFocusHandle>,
    /// Asked for before the field existed. `update` raises a prompt and focuses
    /// its first field in one go, and the field is only made when the prompt is
    /// drawn.
    wanted: Option<&'static str>,
}

impl Model {
    /// Starts the application: `task` is what it asked for on the way up.
    ///
    /// Fails only when the operating system will not give tokio its threads.
    pub fn new(
        state: Hidegit,
        task: Task<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .thread_name("hidegit-worker")
            .enable_all()
            .build()?;
        let (items, mut arriving) = mpsc::unbounded();

        let inbox = cx.spawn_in(window, async move |model, cx| {
            while let Some(item) = arriving.next().await {
                // In this window. GPUI takes the one that drew from the model last for the
                // model's own, and that is the settings once they were open.
                let received = cx.update(|window, cx| {
                    model.update(cx, |model, cx| model.receive(item, window, cx))
                });
                // The window has gone, and the application with it.
                if !matches!(received, Ok(Ok(()))) {
                    break;
                }
            }
        });

        // Focus decides how often pull requests are polled, so it has to be
        // observed rather than assumed.
        let activation = cx.observe_window_activation(window, |model, window, cx| {
            // It is changed in the system's settings, so on the way back from there.
            #[cfg(not(test))]
            crate::motion::follow(model.state().app.reduce_motion, cx);
            model.send(
                Message::WindowFocused(window.is_window_active()),
                window,
                cx,
            );
        });

        let bounds = cx.observe_window_bounds(window, |model, window, cx| {
            model.moved = Some(placement(window, cx));
            model.settling = Some(cx.spawn(async move |model, cx| {
                cx.background_executor().timer(SETTLED).await;
                // The window may have closed meanwhile.
                let _ = model.update(cx, |model, _| model.settle());
            }));
        });
        // The two ways out: the application quits, or its window closes.
        cx.on_app_quit(|model, _| {
            model.leave();
            std::future::ready(())
        })
        .detach();
        cx.on_release(|model, _| model.leave()).detach();

        let mut model = Self {
            state,
            keeper: None,
            live: Some(Live {
                runtime: Runtime(Some(runtime)),
                items,
                running: Vec::new(),
                _inbox: inbox,
            }),
            fields: Fields::default(),
            #[cfg(any(test, feature = "fixtures"))]
            sent: Vec::new(),
            _activation: Some(activation),
            _bounds: Some(bounds),
            moved: None,
            settling: None,
        };
        model.start(task);
        Ok(model)
    }

    /// Has `keeper` write down what should be there next time.
    #[must_use]
    pub fn kept_by(mut self, keeper: Box<dyn Keeper>) -> Self {
        self.keeper = Some(keeper);
        // It has begun to open what it starts with.
        if let Some(keeper) = &mut self.keeper {
            keeper.keep(&mut self.state.app);
        }
        self
    }

    /// Has the place of the window written down, if it moved.
    fn settle(&mut self) {
        if let (Some(to), Some(keeper)) = (self.moved.take(), &mut self.keeper) {
            keeper.moved(to, &self.state.app);
        }
    }

    fn leave(&mut self) {
        self.settle();
        self.state.on_the_way_out();
        if let Some(keeper) = &mut self.keeper {
            keeper.ended();
        }
    }

    pub fn state(&self) -> &Hidegit {
        &self.state
    }

    /// Runs `update`, carries out what it asks for, and draws again.
    pub fn send(&mut self, message: Message, _window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(any(test, feature = "fixtures"))]
        self.sent.push(message.clone());

        if let Some(keeper) = &mut self.keeper {
            keeper.notice(&message);
        }
        let task = self.state.update(message);
        if let Some(keeper) = &mut self.keeper {
            keeper.keep(&mut self.state.app);
        }
        self.start(task);
        cx.notify();
    }

    /// Says how the diff that is drawn fits. Nobody asked for anything with that.
    pub fn diff_fits(&mut self, is_narrow: bool, cx: &mut Context<Self>) {
        let task = self.state.update(Message::DiffFitted { is_narrow });
        self.start(task);
        cx.notify();
    }

    /// Introduces a text field, under the name `update` focuses it by.
    ///
    /// Every field has to be introduced, whether or not anything focuses it: this
    /// is also how [`Model::is_typing`] knows that a key belongs to one. Calling
    /// it again on every render is fine.
    pub fn field(
        &mut self,
        name: &'static str,
        handle: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fields.known.insert(name, handle.downgrade());
        if self.fields.wanted == Some(name) {
            self.fields.wanted = None;
            window.focus(handle, cx);
        }
    }

    /// Whether a text field has the keyboard.
    pub fn is_typing(&self, window: &Window) -> bool {
        self.fields
            .known
            .values()
            .filter_map(WeakFocusHandle::upgrade)
            .any(|field| field.is_focused(window))
    }

    fn receive(&mut self, item: Item<Message>, window: &mut Window, cx: &mut Context<Self>) {
        match item {
            Item::Message(message) => self.send(message, window, cx),
            Item::Request(request) => self.carry_out(request, window, cx),
        }
    }

    /// Does what only a window can.
    fn carry_out(&mut self, request: UiRequest, window: &mut Window, cx: &mut Context<Self>) {
        match request {
            UiRequest::Focus(name) => {
                let field = self.fields.known.get(name).and_then(|f| f.upgrade());
                match field {
                    Some(field) => window.focus(&field, cx),
                    None => self.fields.wanted = Some(name),
                }
            }
            UiRequest::FocusNext => window.focus_next(cx),
            UiRequest::IsTyping(reply) => {
                // Nobody listening any more is not a failure: whatever asked has
                // moved on.
                let _ = reply.send(self.is_typing(window));
            }
            UiRequest::Leave {
                opens,
                repositories,
            } => match opens {
                Some(program) => {
                    let repositories = repositories.into_iter().map(Into::into).collect();
                    cx.set_restart_path(program);
                    cx.set_restart_arguments(repositories);
                    cx.restart();
                }
                None => cx.quit(),
            },
            UiRequest::ToFront => {
                cx.activate(true);
                window.activate_window();
            }
            UiRequest::PullRequests => cx.emit(PullRequestsWanted),
            UiRequest::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            UiRequest::PickFolder { title, reply } => {
                let picking = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(title.into()),
                });
                let items = self.live.as_ref().map(|live| live.items.clone());
                cx.background_spawn(async move {
                    let picked = match picking.await {
                        Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "the folder picker could not be opened");
                            let failed = Message::FolderPickerFailed(format!("{error:#}"));
                            if let Some(items) = items {
                                let _ = items.unbounded_send(Item::Message(failed));
                            }
                            None
                        }
                        // The platform dropped the question.
                        Err(_) => None,
                    };
                    let _ = reply.send(picked);
                })
                .detach();
            }
        }
    }

    /// Runs a task, and brings what is running into line with the state that
    /// asked for it.
    fn start(&mut self, task: Task<Message>) {
        let Some(live) = &mut self.live else {
            return;
        };

        if let Some(mut stream) = task.into_stream() {
            let items = live.items.clone();
            live.runtime.spawn(async move {
                while let Some(item) = stream.next().await {
                    if items.unbounded_send(item).is_err() {
                        break;
                    }
                }
            });
        }

        let wanted = self.state.running();
        live.running.retain(|(job, _)| wanted.contains(job));
        for job in wanted {
            if live.running.iter().all(|(known, _)| *known != job) {
                let started = Job(live.launch(&job));
                live.running.push((job, started));
            }
        }
    }
}

fn placement(window: &Window, cx: &gpui::App) -> Placement {
    // Of a window that fills the screen, where it goes back to. With the shadow, where
    // the window draws it, which is part of its size when it is opened again.
    let bounds = window.window_bounds().get_bounds();
    let display = window.display(cx).and_then(|display| display.uuid().ok());
    Placement {
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
        origin: Some((bounds.origin.x.into(), bounds.origin.y.into())),
        display: display.map(|uuid| uuid.to_string()),
    }
}

impl Live {
    fn launch(&self, job: &Running) -> Option<AbortHandle> {
        let items = self.items.clone();
        // False once nobody is reading.
        let say = move |message| items.unbounded_send(Item::Message(message)).is_ok();

        match job {
            Running::Watch(target) => {
                let changes = watcher::changes(target.clone());
                Some(self.runtime.spawn(async move {
                    let mut changes = std::pin::pin!(changes);
                    while let Some(message) = changes.next().await {
                        if !say(message) {
                            break;
                        }
                    }
                }))
            }
            Running::Poll { index, every } => {
                let (index, every) = (*index, *every);
                Some(self.runtime.spawn(async move {
                    // Waits first: whatever opened the repository asked once
                    // already.
                    loop {
                        tokio::time::sleep(every).await;
                        if !say(Message::Repo(index, RepoMessage::PrsRefreshRequested)) {
                            break;
                        }
                    }
                }))
            }
            Running::Clicks(clicks) => {
                let clicks = clicks.clone();
                Some(self.runtime.spawn(async move {
                    while let Some(subject) = clicks.next().await {
                        if !say(Message::NotificationClicked(subject)) {
                            break;
                        }
                    }
                }))
            }
            Running::Updates => Some(self.runtime.spawn(async move {
                // What the window needs to show itself goes first.
                tokio::time::sleep(SETTLED).await;
                while say(UpdateMessage::Look { asked: false }.into()) {
                    tokio::time::sleep(hidegit_forge::update::INTERVAL).await;
                }
            })),
        }
    }
}

#[cfg(any(test, feature = "fixtures"))]
impl Model {
    /// Starts from a ready-made state, runs no task, and keeps what was sent.
    pub fn fixed(state: Hidegit, _cx: &mut Context<Self>) -> Self {
        Self {
            state,
            keeper: None,
            live: None,
            fields: Fields::default(),
            sent: Vec::new(),
            _activation: None,
            _bounds: None,
            moved: None,
            settling: None,
        }
    }

    /// Everything sent so far, oldest first.
    pub fn sent(&self) -> &[Message] {
        &self.sent
    }
}

#[cfg(test)]
impl Model {
    pub(crate) fn running(&self) -> impl Iterator<Item = &Running> {
        self.live
            .iter()
            .flat_map(|live| live.running.iter().map(|(running, _)| running))
    }

    pub(crate) fn is_waiting_for_a_field(&self) -> bool {
        self.fields.wanted.is_some()
    }
}
