use super::verify::{verify_candidate, VerifyAttempt};
use super::CandidateStrategy;
use crate::Failure;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct LadderResult {
    pub attempts: Vec<VerifyAttempt>,
    pub winning_strategy: Option<CandidateStrategy>,
    pub failure: Option<Failure>,
    pub exit_code: i32,
}

impl LadderResult {
    pub fn passed(&self) -> bool {
        self.exit_code == 0 && self.winning_strategy.is_some()
    }
}

fn short_reason(failure: Option<&Failure>) -> String {
    match failure {
        Some(Failure::ProbeLeakDetected { leaked_paths }) if !leaked_paths.is_empty() => {
            if leaked_paths.len() == 1 {
                format!("leaked {}", leaked_paths[0])
            } else {
                format!(
                    "leaked {} (+{} more)",
                    leaked_paths[0],
                    leaked_paths.len() - 1
                )
            }
        }
        Some(Failure::ProbeLeakDetected { .. }) => "leak detected".into(),
        Some(Failure::ProbeSingleInstanceCollapse { detail }) => detail.clone(),
        Some(Failure::ProbeInconclusive { reason }) => reason.clone(),
        Some(other) => other.to_string(),
        None => "unknown failure".into(),
    }
}

/// Verifies candidate strategies in order, stopping at the first full pass.
/// When every candidate fails, the highest-signal failure (22 > 23 > 24) wins.
pub fn run_ladder(
    binary: &Path,
    strategies: &[CandidateStrategy],
    timeout_secs: u64,
    keep_workdir: bool,
    progress: &mut dyn FnMut(&str),
) -> LadderResult {
    if strategies.is_empty() {
        let failure = Failure::ProbeInconclusive {
            reason: "fingerprint produced no candidate strategies".into(),
        };
        progress("candidate comparison:");
        progress("  none: no candidate strategies");
        return LadderResult {
            attempts: vec![],
            winning_strategy: None,
            failure: Some(failure),
            exit_code: 24,
        };
    }
    let total = strategies.len();
    let mut attempts = Vec::with_capacity(total);
    for (index, strategy) in strategies.iter().enumerate() {
        let attempt = verify_candidate(binary, strategy, timeout_secs, keep_workdir, progress);
        if attempt.passed {
            progress(&format!(
                "candidate {}/{} ({}): PASS (0 leaks, dual PIDs verified, {:.1}s)",
                index + 1,
                total,
                strategy.name,
                attempt.duration_ms as f64 / 1000.0
            ));
            attempts.push(attempt);
            return LadderResult {
                attempts,
                winning_strategy: Some(strategy.clone()),
                failure: None,
                exit_code: 0,
            };
        }
        let reason = short_reason(attempt.failure.as_ref());
        progress(&format!(
            "candidate {}/{} ({}): FAIL (exit {}: {reason})",
            index + 1,
            total,
            strategy.name,
            attempt.exit_code
        ));
        let cleanup_blocked = attempt.cleanup_blocked();
        attempts.push(attempt);
        if cleanup_blocked {
            progress("stopping the strategy ladder: probe workspace cleanup was not verified");
            break;
        }
    }
    progress("candidate comparison:");
    for (index, attempt) in attempts.iter().enumerate() {
        let reason = short_reason(attempt.failure.as_ref());
        progress(&format!(
            "  {}/{} {}: FAIL exit {} ({reason})",
            index + 1,
            total,
            attempt.strategy_name,
            attempt.exit_code
        ));
    }
    let chosen_failure = attempts
        .iter()
        .find(|attempt| attempt.exit_code == 22)
        .or_else(|| attempts.iter().find(|attempt| attempt.exit_code == 23))
        .or_else(|| attempts.iter().find(|attempt| attempt.cleanup_blocked()))
        .or_else(|| attempts.first())
        .and_then(|attempt| attempt.failure.clone());
    let failure = chosen_failure.unwrap_or_else(|| Failure::ProbeInconclusive {
        reason: "all candidate strategies failed".into(),
    });
    let exit_code = failure.code();
    LadderResult {
        attempts,
        winning_strategy: None,
        failure: Some(failure),
        exit_code,
    }
}
