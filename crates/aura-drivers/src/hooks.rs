//! Test hooks: delays that integration tests inject through the environment, to force an
//! interleaving that scheduling alone would not. They exist only with the `test-hooks` feature,
//! which aura-server's tests enable (a dev-dependency feature); a shipped build carries none of
//! it, not even the variable names.

/// Where a test may hold things up.
#[derive(Clone, Copy, Debug)]
pub enum Hook {
    /// Before a turn is handed to the agent (`AURA_TEST_TURN_PREP_MS`).
    TurnPrep,
    /// Before the driver kills its agent (`AURA_TEST_KILL_DELAY_MS`).
    KillDelay,
    /// After a confirmation failure is decided, before it is acted on (`AURA_TEST_FAIL_PAUSE_MS`).
    FailPause,
    /// Before a confirmed version is written (`AURA_TEST_COMMIT_DELAY_MS`).
    CommitDelay,
    /// In a generation's relay, after its retirement check and before it forwards a
    /// non-retryable error (`AURA_TEST_RELAY_ERROR_PAUSE_MS`).
    RelayErrorPause,
    /// The unreaped wait for an exited leader fails (`AURA_TEST_UNREAPED_WAIT_FAILS`, any value).
    UnreapedWaitFails,
}

#[cfg(feature = "test-hooks")]
fn var(h: Hook) -> &'static str {
    match h {
        Hook::TurnPrep => "AURA_TEST_TURN_PREP_MS",
        Hook::KillDelay => "AURA_TEST_KILL_DELAY_MS",
        Hook::FailPause => "AURA_TEST_FAIL_PAUSE_MS",
        Hook::CommitDelay => "AURA_TEST_COMMIT_DELAY_MS",
        Hook::RelayErrorPause => "AURA_TEST_RELAY_ERROR_PAUSE_MS",
        Hook::UnreapedWaitFails => "AURA_TEST_UNREAPED_WAIT_FAILS",
    }
}

/// Wait as long as the test asked for at `h` (with the feature off: nothing, at once).
pub async fn delay(h: Hook) {
    #[cfg(feature = "test-hooks")]
    if let Some(ms) = std::env::var(var(h))
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
    #[cfg(not(feature = "test-hooks"))]
    let _ = h;
}

/// Whether the test switched `h` on (with the feature off: never).
pub fn on(h: Hook) -> bool {
    #[cfg(feature = "test-hooks")]
    let on = std::env::var_os(var(h)).is_some();
    #[cfg(not(feature = "test-hooks"))]
    let on = {
        let _ = h;
        false
    };
    on
}
