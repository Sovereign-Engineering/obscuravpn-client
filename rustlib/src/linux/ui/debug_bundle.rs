use crate::debug_bundle::service::ServiceDebugBundleHandle;
use crate::debug_bundle::ui::{populate_ui_debug_bundle, zip_and_remove_dir};
use crate::debug_bundle::{DIR_PREFIX, make_private_temp_dir, try_copy_dir_contents_recursive};
use crate::linux::ui::ipc::run_command;
use crate::manager_cmd::ManagerCmd;
use camino::{Utf8Path, Utf8PathBuf};
use chrono::{SecondsFormat, Utc};

pub async fn create_combined_debug_bundle(user_feedback: String, ui_log_dir: Option<&Utf8Path>) -> Result<Utf8PathBuf, ()> {
    let work_dir = make_private_temp_dir().await?;
    let staging = work_dir.join("staging");
    tokio::fs::create_dir(&staging)
        .await
        .map_err(|error| tracing::error!(message_id = "sK8dQv3B", ?error, %staging, "failed to create debug bundle staging dir"))?;

    let collect_service_bundle = async {
        match run_command::<ServiceDebugBundleHandle>(ManagerCmd::CreateServiceDebugBundle {}).await {
            Ok(Ok(ServiceDebugBundleHandle { path, token })) => {
                try_copy_dir_contents_recursive(&path, &staging).await;
                tracing::info!(message_id = "tS9bWk5H", %path, "copied service debug bundle into staging");
                match run_command::<()>(ManagerCmd::DeleteServiceDebugBundle { token }).await {
                    Ok(Ok(())) => tracing::info!(message_id = "gN4xQd8V", "service deleted its debug bundle dir"),
                    Ok(Err(error)) => tracing::error!(message_id = "uD9gYm4R", ?error, "service failed to delete service debug bundle"),
                    Err(error) => tracing::error!(message_id = "aK6pWv3T", ?error, "failed to send delete service debug bundle command"),
                }
            }
            Ok(Err(error)) => tracing::error!(message_id = "eW5jTq8B", ?error, "service failed to create service debug bundle"),
            Err(error) => tracing::error!(message_id = "hN2sXf7L", ?error, "failed to send create service debug bundle command"),
        }
    };

    let user_feedback = (!user_feedback.is_empty()).then_some(user_feedback.as_str());
    let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    tokio::join!(collect_service_bundle, populate_ui_debug_bundle(&staging, user_feedback, &timestamp));
    if let Some(ui_log_dir) = ui_log_dir {
        try_copy_dir_contents_recursive(ui_log_dir, &staging.join("logs-ui")).await;
    }

    let timestamp = timestamp.replace(':', "-");
    zip_and_remove_dir(&staging, &work_dir, format!("{DIR_PREFIX}{timestamp}")).await
}
