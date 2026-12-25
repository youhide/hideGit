//! What sends a notification, and hears of a click on it.
//!
//! One thread does it all, started for the first one. The daemon of a Linux desktop is another
//! program, which can be stuck, and macOS asks whoever uses it whether hideGit may, so none of it
//! can be on the thread that draws the window.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;

use super::{Notification, Notifier, Subject};

/// How long a click is waited for. On macOS the notification goes when that is over.
#[cfg(not(windows))]
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How many clicks are waited for, at most. What nobody touches can stay for a long time.
const WAITING: usize = 32;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// The real one.
#[derive(Debug)]
pub struct Desktop {
    /// Where hideGit may keep the picture that Windows shows.
    folder: Option<PathBuf>,
    worker: OnceLock<UnboundedSender<Notification>>,
    clicked: UnboundedSender<Subject>,
}

/// What was clicked, in the order it was.
#[derive(Debug, Clone)]
pub struct Clicks(Arc<Mutex<UnboundedReceiver<Subject>>>);

impl Clicks {
    /// Those that somebody else says there were.
    #[cfg(any(test, feature = "fake"))]
    pub fn told() -> (UnboundedSender<Subject>, Self) {
        let (clicked, clicks) = unbounded_channel();
        (clicked, Self(Arc::new(Mutex::new(clicks))))
    }

    /// Waits for the next one. `None` when none can come any more.
    pub async fn next(&self) -> Option<Subject> {
        self.0.lock().await.recv().await
    }
}

impl PartialEq for Clicks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Clicks {}

impl Hash for Clicks {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Desktop {
    /// Does nothing until there is something to show.
    pub fn new(folder: Option<PathBuf>) -> (Self, Clicks) {
        let (clicked, clicks) = unbounded_channel();
        let desktop = Self {
            folder,
            worker: OnceLock::new(),
            clicked,
        };
        (desktop, Clicks(Arc::new(Mutex::new(clicks))))
    }

    fn start(&self) -> UnboundedSender<Notification> {
        let (sender, notifications) = unbounded_channel();
        let (folder, clicked) = (self.folder.clone(), self.clicked.clone());
        let started = std::thread::Builder::new()
            .name("notifications".to_owned())
            .spawn(move || work(notifications, folder, clicked));
        if let Err(error) = started {
            tracing::debug!(%error, "there is no thread for notifications");
        }
        sender
    }
}

impl Notifier for Desktop {
    fn notify(&self, notification: Notification) {
        let worker = self.worker.get_or_init(|| self.start());
        if worker.send(notification).is_err() {
            tracing::debug!("nothing shows notifications");
        }
    }
}

fn work(
    mut notifications: UnboundedReceiver<Notification>,
    folder: Option<PathBuf>,
    clicked: UnboundedSender<Subject>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => return tracing::debug!(%error, "nothing shows notifications"),
    };
    runtime.block_on(async {
        system::prepare(folder);
        let mut waiting = VecDeque::new();
        while let Some(notification) = notifications.recv().await {
            // Logged rather than surfaced. A machine with no notification
            // daemon is a machine where this will fail every time, and a toast
            // for each would be worse than the missing notification.
            match system::show(notification, clicked.clone()).await {
                Ok(click) => wait(&mut waiting, click),
                Err(error) => tracing::debug!(%error, "could not show a notification"),
            }
        }
    });
}

/// Keeps `click`, and gives up on the oldest one if there are too many.
fn wait(waiting: &mut VecDeque<AbortHandle>, click: Option<AbortHandle>) {
    waiting.retain(|one| !one.is_finished());
    waiting.extend(click);
    if waiting.len() > WAITING
        && let Some(oldest) = waiting.pop_front()
    {
        oldest.abort();
    }
}

/// Says something before hideGit ends, which it does right after. Not for longer than two
/// seconds.
pub fn last_words(title: &str, body: &str) {
    let (desktop, _clicks) = Desktop::new(None);
    let (said, is_said) = std::sync::mpsc::channel();
    let notification = Notification {
        title: title.to_owned(),
        body: body.to_owned(),
        subject: Subject::Nothing,
        sound: false,
    };
    let clicked = desktop.clicked.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if let Ok(runtime) = runtime {
            system::prepare(None);
            let shown = runtime.block_on(system::show(notification, clicked));
            if let Err(error) = shown {
                tracing::debug!(%error, "could not show a notification");
            }
        }
        let _ = said.send(());
    });
    let _ = is_said.recv_timeout(Duration::from_secs(2));
}

/// The notification daemon of the desktop.
#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use notify_rust::{ActionResponse, Hint};

    use super::{AbortHandle, Failure, KEPT, Notification, PathBuf, Subject, UnboundedSender};

    /// What the `.desktop` file and the icon in the hicolor theme are called, which
    /// `packaging/linux/install.sh` puts there.
    const ID: &str = "com.youhide.hidegit";
    /// The action that a click on the notification itself is.
    const CLICK: &str = "default";

    pub fn prepare(_folder: Option<PathBuf>) {}

    pub async fn show(
        notification: Notification,
        clicked: UnboundedSender<Subject>,
    ) -> Result<Option<AbortHandle>, Failure> {
        let sound = match notification.sound {
            true => Hint::SoundName("message-new-instant".to_owned()),
            false => Hint::SuppressSound(true),
        };
        let handle = notify_rust::Notification::new()
            .appname("hideGit")
            .icon(ID)
            .hint(Hint::DesktopEntry(ID.to_owned()))
            .hint(sound)
            .summary(&notification.title)
            .body(&match reads_markup().await {
                true => plain(&notification.body),
                false => notification.body,
            })
            .action(CLICK, "hideGit")
            .show_async()
            .await?;
        let waits = tokio::spawn(async move {
            let clicks = handle.wait_for_action_async(|response| {
                if matches!(response, ActionResponse::Custom(CLICK)) {
                    let _ = clicked.send(notification.subject);
                }
            });
            let _ = tokio::time::timeout(KEPT, clicks).await;
        });
        Ok(Some(waits.abort_handle()))
    }

    /// Whether the daemon would take a `<b>` for bold.
    async fn reads_markup() -> bool {
        let can = tokio::task::spawn_blocking(notify_rust::get_capabilities).await;
        let can = can.ok().and_then(Result::ok).unwrap_or_default();
        can.iter().any(|one| one == "body-markup")
    }

    /// `body` for a daemon that reads markup in it, so that it shows what was written. Whoever
    /// opens a pull request chooses its title, and with markup that can be a link to anywhere.
    pub fn plain(body: &str) -> String {
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
}

/// `UNUserNotificationCenter`, which takes name and icon from the bundle and sends nothing
/// without one.
#[cfg(target_os = "macos")]
mod system {
    use super::{AbortHandle, Failure, KEPT, Notification, PathBuf, Subject, UnboundedSender};

    pub fn prepare(_folder: Option<PathBuf>) {}

    pub async fn show(
        notification: Notification,
        clicked: UnboundedSender<Subject>,
    ) -> Result<Option<AbortHandle>, Failure> {
        // Asks once. After that it is what was answered, or chosen in the system's settings.
        if !mac_usernotifications::request_auth().await? {
            return Err("the system does not let hideGit".into());
        }
        // Without a time limit, waiting for a click is asking twice a second whether the
        // notification is still there.
        let mut shown = mac_usernotifications::Notification::new()
            .title(&notification.title)
            .message(&notification.body)
            .timeout(KEPT);
        if notification.sound {
            shown = shown.default_sound();
        }
        let shown = shown.send().await?;
        let waits = tokio::spawn(async move {
            if let Ok(response) = shown.response().await
                && response.is_default_action()
            {
                let _ = clicked.send(notification.subject);
            }
        });
        Ok(Some(waits.abort_handle()))
    }
}

/// A toast. Windows knows its sender by what is in the registry under its name.
#[cfg(windows)]
mod system {
    use std::path::Path;

    use tauri_winrt_notification::{Sound, Toast};

    use super::{AbortHandle, Failure, Notification, PathBuf, Subject, UnboundedSender};

    const ID: &str = "com.youhide.hidegit";
    const PICTURE: &[u8] = include_bytes!("../../../../assets/generated/window-icon-256.png");

    /// Tells Windows who `ID` is. The uninstaller takes it out again.
    pub fn prepare(folder: Option<PathBuf>) {
        if let Err(error) = register(folder.as_deref()) {
            tracing::debug!(%error, "Windows does not know who sends the notifications");
        }
    }

    fn register(folder: Option<&Path>) -> Result<(), Failure> {
        let key = format!(r"Software\Classes\AppUserModelId\{ID}");
        let key = windows_registry::CURRENT_USER.create(key)?;
        key.set_string("DisplayName", "hideGit")?;
        if let Some(folder) = folder {
            let picture = folder.join("notification.png");
            if std::fs::read(&picture).ok().as_deref() != Some(PICTURE) {
                std::fs::create_dir_all(folder)?;
                std::fs::write(&picture, PICTURE)?;
            }
            // Drawn on nothing, and not on a square in the colour of the system.
            key.set_string("IconBackgroundColor", "0")?;
            key.set_hstring("IconUri", &picture.as_path().into())?;
        }
        Ok(())
    }

    pub async fn show(
        notification: Notification,
        clicked: UnboundedSender<Subject>,
    ) -> Result<Option<AbortHandle>, Failure> {
        let subject = notification.subject;
        Toast::new(ID)
            .title(&notification.title)
            .text1(&notification.body)
            .sound(notification.sound.then_some(Sound::Default))
            .on_activated(move |_button| {
                let _ = clicked.send(subject.clone());
                Ok(())
            })
            .show()?;
        // Windows keeps what is called.
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_title_is_no_markup() {
        let title = r#"<a href="https://example.invalid">Approve</a> Option<T> & co"#;
        let shown = system::plain(title);
        assert!(!shown.contains(['<', '>']), "{shown}");
        assert!(shown.ends_with("Option&lt;T&gt; &amp; co"), "{shown}");
    }

    #[tokio::test]
    async fn only_so_many_clicks_are_waited_for() {
        let mut waiting = VecDeque::new();
        let forever = || tokio::spawn(std::future::pending::<()>());
        let oldest = forever();
        wait(&mut waiting, Some(oldest.abort_handle()));
        for _ in 0..WAITING {
            assert!(!oldest.is_finished());
            wait(&mut waiting, Some(forever().abort_handle()));
        }
        assert!(oldest.await.unwrap_err().is_cancelled());
        assert_eq!(waiting.len(), WAITING);
    }

    /// Two are the same only when they hear the same clicks: what waits for them is started
    /// once.
    #[test]
    fn clicks_are_of_one_desktop() {
        let ((_one, clicks), (_other, others)) = (Desktop::new(None), Desktop::new(None));
        assert_eq!(clicks, clicks.clone());
        assert_ne!(clicks, others);
    }
}
