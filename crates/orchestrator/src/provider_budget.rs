//! Admission for provider requests charged directly to the session.
//! Usage is measured after a completion. The estimate used here limits
//! new work, independently of the provider's own billing and tokenization.

use concerto_core::policy::SpendTracker;
use concerto_core::traits::provider::LlmProvider;
use concerto_core::types::CompletionRequest;
use concerto_core::OrchestratorError;
use concerto_providers::context_guard::estimate_request_tokens;

/// Successful and explicitly incomplete turns can both carry usage.
/// Only successful turns retain content for the output fallback. Provider
/// errors without any terminal report are never billed as completions.
pub(crate) fn terminal_tokens(
    request: &CompletionRequest,
    result: &Result<crate::prompts::CompletedTurn, OrchestratorError>,
) -> Option<(u64, u64)> {
    let (usage, estimated_out) = match result {
        Ok(turn) => {
            let calls = serde_json::to_vec(&turn.tool_calls).map_or(0, |v| v.len() as u64);
            let output = (turn.text.len() as u64).saturating_add(calls).div_ceil(4);
            (turn.usage.unwrap_or_default(), output)
        }
        Err(OrchestratorError::Provider(error)) => (error.reported_usage()?, 0),
        Err(_) => return None,
    };
    let input = usage.prompt_tokens.unwrap_or_else(|| estimate_request_tokens(request));
    Some((input, usage.completion_tokens.unwrap_or(estimated_out)))
}

fn blocked(reason: String) -> OrchestratorError {
    OrchestratorError::SpendLimit { reason }
}

pub(crate) fn check_balance(spent: f64, cap: f64) -> Result<(), OrchestratorError> {
    if !spent.is_finite() || spent < 0.0 || !cap.is_finite() || cap <= 0.0 {
        return Err(blocked("Invalid session spending amount or limit.".into()));
    }
    if spent >= cap {
        return Err(blocked(format!(
            "Estimated usage ${spent:.6} reached the ${cap:.6} limit. No further request was sent."
        )));
    }
    Ok(())
}

pub(crate) fn limit_request(
    tracker: &SpendTracker,
    provider: &dyn LlmProvider,
    request: &mut CompletionRequest,
) -> Result<(), OrchestratorError> {
    let Some(cap) = tracker.session_cap() else { return Ok(()) };
    let spent = tracker.session_total();
    check_balance(spent, cap)?;
    let input = estimate_request_tokens(request);
    let reserve = request.max_tokens.unwrap_or_else(|| {
        provider.context_capacity(&request.model).reserved_for_response.max(4096)
    });
    let remaining = cap - spent;
    let estimate = |output| provider.approximate_cost(input, output);
    let limit = affordable_output(remaining, reserve, estimate).ok_or_else(|| blocked(format!(
        "The estimated prompt and one output token exceed the remaining ${remaining:.6}. Try less context or a cheaper model."
    )))?;
    // Keep an uncapped, zero-priced provider's defaults unchanged. For paid
    // providers use the same response reservation as the context guard.
    if limit < reserve || estimate(reserve) > 0.0 {
        request.max_tokens = Some(limit);
    }
    Ok(())
}

/// Provider cost estimates are non-decreasing in the number of output
/// tokens. Binary search bounds work to 64 comparisons even for u64::MAX.
fn affordable_output(remaining: f64, reserve: u64, cost: impl Fn(u64) -> f64) -> Option<u64> {
    let fits = |tokens| {
        let price = cost(tokens);
        price.is_finite() && price >= 0.0 && price <= remaining
    };
    if reserve == 0 || !fits(1) {
        return None;
    }
    if fits(reserve) {
        return Some(reserve);
    }
    let (mut low, mut high) = (1, reserve);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if fits(middle) {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    Some(low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_spend_limit_refuses_equal_over_and_invalid_ledger_values() {
        for (spent, cap) in [
            (0.50, 0.50),
            (0.51, 0.50),
            (f64::NAN, 0.5),
            (-0.1, 0.5),
            (0.0, 0.0),
            (0.0, f64::INFINITY),
            (0.0, f64::NAN),
        ] {
            assert!(check_balance(spent, cap).is_err());
        }
        assert!(check_balance(0.49, 0.5).is_ok());
    }

    #[test]
    fn session_spend_limit_bounds_output_without_rounding_up_or_relaxing_a_request() {
        let price = |tokens| 4.0 + tokens as f64 * 2.0;
        assert_eq!(affordable_output(5.99, 4, price), None);
        assert_eq!(affordable_output(6.0, 4, price), Some(1));
        assert_eq!(affordable_output(9.99, u64::MAX, price), Some(2));
        assert_eq!(affordable_output(10.0, 4096, price), Some(3));
        assert_eq!(affordable_output(99.0, 2, price), Some(2));
        assert_eq!(affordable_output(1.0, 0, |_| 0.0), None);
        for price in [f64::NAN, f64::INFINITY, -1.0] {
            assert_eq!(affordable_output(1.0, 4, |_| price), None);
        }
    }
}
