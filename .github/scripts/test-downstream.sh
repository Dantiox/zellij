#!/usr/bin/env bash
# Run from the workspace root. Keep the server test build small on hosted runners.
set -euo pipefail
exec </dev/null

index_tests=(
    session_serialization::tests::can_serialize_tab_with_a_single_tiled_pane
    session_index::tests::fresh_index_is_private_during_the_first_wal_transaction
    session_index::tests::index_accepts_parent_aliases_and_rejects_linked_files
    session_index::tests::backfill_reads_existing_saved_sessions_once
    session_index::tests::an_index_from_before_ids_gains_the_id_column_and_keeps_its_rows
)
snapshot_tests=(
    background_jobs::tests::an_exited_session_is_aged_by_its_last_change_where_creation_time_is_unavailable
    background_jobs::tests::an_exited_session_is_aged_by_its_creation_time_where_available
    background_jobs::tests::a_session_folder_without_a_layout_is_not_resurrectable_where_creation_time_is_unavailable
    background_jobs::private_state::tests::failed_write_leaves_previous_snapshot_intact
    background_jobs::private_state::tests::private_snapshot_preserves_layout_identity
    background_jobs::private_state::tests::snapshot_rejects_links_and_invalid_names
)
ipc_tests=(
    ipc::peer::tests::both_local_endpoints_match_the_current_user
    ipc::peer::tests::unknown_and_different_users_are_denied
    ipc::peer::tests::selinux_context_includes_the_entire_range
    ipc::framing::tests::callback_holds_the_receive_lease_and_releases_it_on_failure
    ipc::isolated_reader::tests::actual_receiver_handoff_preserves_prefetched_bytes
    ipc::isolated_reader::tests::mixed_messages_keep_order_and_control_out_of_helper
    ipc::isolated_reader::tests::large_native_startup_frame_uses_the_bounded_helper_path
    ipc::isolated_reader::tests::diagnostic_classes_do_not_recover_a_failed_stream
    ipc::isolated_reader::tests::malformed_outer_fields_never_fall_back_to_control_decoder
    ipc::isolated_reader::tests::failed_reader_drops_buffered_transport
    ipc::isolated_reader::tests::unwinding_validator_cannot_resume_the_stream
    ipc::isolated_reader::tests::bad_helper_reply_poisoned_even_with_prefetched_control
    ipc::isolated_reader::tests::invalid_structured_frame_and_over_limit_render_fail_closed
    ipc::framing::tests::exact_boundary_and_interrupted_reads_release_the_budget
    ipc::framing::tests::large_reads_leave_room_for_small_messages
    ipc::framing::tests::interrupted_bulk_read_keeps_an_independent_reader_responsive
    ipc::framing::tests::bulk_growth_stops_before_the_reserve_and_releases_the_lease
    ipc::tests::size_tests::utf8_paste_and_inline_graphics_roundtrip
    ipc::tests::roundtrip_tests::server_client_contract
    ipc::tests::socket_tests::multiple_messages_in_sequence
    ipc::tests::socket_tests::receiver_recovers_from_an_undecodable_message
)
tests=(
    session_state_tests::owner_forward_reply_consumes_token_once
    session_state_tests::foreign_forward_reply_preserves_owner_and_disconnect_cleanup
    session_state_tests::remove_client_returns_stuck_forward_tokens
    route::tests::host_terminal_events_require_an_admitted_participant_opening
    route::tests::watcher_registration_is_once_per_connection
    route::tests::cli_actions_falling_back_to_the_cli_client_id_are_ephemeral
    route::tests::cli_actions_attributed_to_an_attached_client_are_not_ephemeral
    route::tests::non_cli_actions_on_their_own_connection_are_not_ephemeral
    screen::screen_tests::attaching_web_watcher_follows_the_host_tab
    screen::screen_tests::a_watcher_resize_resets_delivery_and_repaints_at_the_new_size
    os_input_output::os_input_output_tests::stalled_client_has_an_independent_payload_budget
    os_input_output::os_input_output_tests::stalled_client_drains_in_order_after_sender_shutdown
    os_input_output::os_input_output_tests::client_buffer_reports_disconnect_when_receiver_is_gone
    os_input_output::os_input_output_tests::client_buffer_refuses_messages_when_limit_is_reached
    plugins::widget::wakeup::tests::power_marker_wakes_each_view_once
    plugins::plugin_tests::widget_grants_cannot_expand_the_clock_api
    plugins::plugin_tests::widget_only_receives_bounded_cli_power_updates
    plugins::plugin_tests::session_pane_commands_need_their_permission
    plugins::plugin_loader::widget_tests::widget_preopens_only_cache_and_inherits_no_environment
    panes::kitty_graphics::grid_state::grid_state_tests::virtual_placements::deleting_one_virtual_placement_keeps_the_other_image_reference
    panes::kitty_graphics::parser::parser_tests::unknown_unicode_placement_modes_are_not_treated_as_placeholders
)
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"

# Cargo succeeds when a filter no longer matches. Check every exact name.
run_checked() {
    local package="$1" mode="$2" results test_name
    shift 2
    local flags=()
    if [[ "$mode" == ignored ]]; then flags+=(--ignored); fi
    results=$(timeout 1800 cargo test --locked -p "$package" --lib --no-default-features \
        -- --exact --format pretty --color never "${flags[@]}" "$@") || {
        printf '%s\n' "$results" >&2
        return 1
    }
    printf '%s\n' "$results"
    for test_name in "$@"; do
        if ! grep -Fxq "test $test_name ... ok" <<<"$results"; then
            printf 'Missing passing regression test: %s\n' "$test_name" >&2
            return 1
        fi
    done
}

run_checked zellij-terminal ignored window::reader_tests::desktop_readers_enforce_policy_before_receiving
run_checked zellij-terminal normal \
    session::connection::tests::permission_denial_ends_connection_retries \
    session::connection::tests::a_watcher_attaches_read_only_and_declares_structured_rendering \
    session::connection::tests::a_watcher_leaves_with_a_key_because_the_detach_action_is_ignored_for_watchers
# Separate processes keep the mask out of parallel tests and the build shell.
(umask 0022; run_checked zellij-server normal "${tests[@]}" "${snapshot_tests[@]}")
(umask 0077; run_checked zellij-server normal "${snapshot_tests[@]}")
(umask 0022; run_checked zellij-utils normal "${index_tests[@]}" "${ipc_tests[@]}")
(umask 0077; run_checked zellij-utils normal "${index_tests[@]}")

# Exercise the isolated prototype without enabling it in the desktop binary.
if [[ $(uname -sm) == 'Linux x86_64' ]]; then
    timeout 900 cargo build --locked --profile test --no-default-features -p zellij-utils --example reader_lab
    # Simulate extra descriptors inherited from a test runner.
    lab="${CARGO_TARGET_DIR:-target}/debug/examples/reader_lab"
    timeout 30 "$lab" check 3</dev/null 17</dev/null
    # The helper receives synthetic render-only packets from two disposable GUI windows.
    run_checked zellij-terminal normal window::isolated_reader_tests::parent_checks_the_exact_envelope_and_reply
    ZELLIJ_READER_LAB="$(realpath "$lab")" run_checked zellij-terminal ignored \
        window::isolated_reader_tests::broker_bounds_io_and_reaps_only_its_own_helper \
        window::isolated_reader_tests::isolated_frames_reach_terminal_state_and_dispatch_input \
        window::isolated_reader_tests::isolated_render_frames_reach_windows_and_survive_a_peer_failure
    # Compile live integration separately. Release builds keep the feature off.
    timeout 900 cargo check --locked --profile test -p zellij-terminal \
        --no-default-features --features experimental-reader-broker
    # Exercise the marker stream without requiring a Wayland display.
    bytes=$(timeout 30 "$lab" process 120 --markers | wc -c)
    (( bytes == 380 * 8 ))
fi
