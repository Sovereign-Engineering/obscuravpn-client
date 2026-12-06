use crate::status::DebugBundleStatus;
use camino::Utf8PathBuf;
use obscuravpn_client::linux::ui::debug_bundle::create_combined_debug_bundle;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy)]
pub enum DebugBundleError {
    InProgress,
    Failed,
}

pub struct GuiDebugBundler {
    ui_log_dir: Option<Utf8PathBuf>,
    status: watch::Sender<DebugBundleStatus>,
}

impl GuiDebugBundler {
    pub fn new(ui_log_dir: Option<Utf8PathBuf>) -> Self {
        Self { ui_log_dir, status: watch::channel(DebugBundleStatus::default()).0 }
    }

    pub fn subscribe(&self) -> watch::Receiver<DebugBundleStatus> {
        self.status.subscribe()
    }

    pub async fn create(&self, user_feedback: String) -> Result<Utf8PathBuf, DebugBundleError> {
        let claimed = self.status.send_if_modified(|status| {
            if status.in_progress {
                return false;
            }
            *status = DebugBundleStatus { in_progress: true, latest_path: None, in_progress_counter: 1 };
            true
        });
        if !claimed {
            tracing::info!(message_id = "wQ7bJs4H", "debug bundle already in progress, rejecting request");
            return Err(DebugBundleError::InProgress);
        }

        let result = create_combined_debug_bundle(user_feedback, self.ui_log_dir.as_deref()).await;

        self.status.send_modify(|status| {
            *status = DebugBundleStatus {
                in_progress: false,
                latest_path: result.as_ref().ok().map(ToString::to_string),
                in_progress_counter: 0,
            };
        });
        result.map_err(|()| DebugBundleError::Failed)
    }
}
