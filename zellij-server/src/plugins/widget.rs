//! Additional restrictions for the optional minute clock and power indicator.
//! This path selects restrictions only. It never grants trust or permissions.
pub(super) mod wakeup;
use std::path::Path;
use zellij_utils::{
    data::{EventType, PipeMessage, PipeSource, PluginCommand},
    input::layout::RunPluginLocation,
};

pub(super) fn matches_path(path: &Path) -> bool {
    path.ends_with("zellij/plugins/zjstatus-minute.wasm")
}

pub(super) fn restricted(location: &RunPluginLocation) -> bool {
    match location {
        RunPluginLocation::File(path) => matches_path(path),
        RunPluginLocation::Remote(url) => matches_path(Path::new(url)),
        RunPluginLocation::Zellij(_) => false,
    }
}

pub(super) fn allows_command(command: &PluginCommand) -> bool {
    match command {
        PluginCommand::SetSelectable(false) => true,
        PluginCommand::Subscribe(events) => events.len() == 1 && events.contains(&EventType::Timer),
        // Initial paint at 100 ms, then the next minute boundary plus 20 ms.
        PluginCommand::SetTimeout(seconds) => (0.020..=61.0).contains(seconds),
        _ => false,
    }
}

pub(super) fn allows_pipe(location: &RunPluginLocation, message: &PipeMessage) -> bool {
    if !restricted(location) {
        return true;
    }
    matches!(message.source, PipeSource::Cli(_))
        && message.name == "zjstatus"
        && message.args.is_empty()
        && message
            .payload
            .as_deref()
            .and_then(|text| text.strip_prefix("zjstatus::pipe::power::"))
            .is_some_and(|status| (1..=32).contains(&status.len()))
}
