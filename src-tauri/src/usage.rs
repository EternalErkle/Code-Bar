use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use serde_json::Value;

use crate::util::resolve_provider_file_path;

/// 进程级共享的 blocking HTTP 客户端。
/// 每次调用都 build 一个 client 会启动一条新的运行时线程，这里只构建一次。
static HTTP_CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();

const MINUTE_MS: i64 = 60 * 1000;
/// The endpoint keeps answering 429 when it is asked again too early.
const MIN_BACKOFF_MS: i64 = 5 * MINUTE_MS;
const MAX_BACKOFF_MS: i64 = 60 * MINUTE_MS;

fn http_client() -> Result<&'static reqwest::blocking::Client, &'static str> {
    HTTP_CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| err.as_str())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelUsageLimit {
    /// Model family as named by the provider, e.g. "opus".
    pub model: String,
    pub used_percent: f64,
    pub resets_at_ms: Option<i64>,
}

/// Structured usage snapshot.
///
/// Every user-visible string is either a number, an epoch-millisecond timestamp,
/// or a stable machine-readable code that the frontend translates. The backend
/// never returns pre-formatted display text.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RunnerUsageSnapshot {
    pub runner_type: String,
    /// Raw plan identifier reported by the provider (not translated).
    pub plan: Option<String>,
    pub five_hour_used_percent: Option<f64>,
    pub five_hour_resets_at_ms: Option<i64>,
    /// Real length of that window when the provider states it, such as "1d".
    pub five_hour_label: Option<String>,
    pub seven_day_used_percent: Option<f64>,
    pub seven_day_resets_at_ms: Option<i64>,
    pub seven_day_label: Option<String>,
    /// Weekly limits for single models, if the plan has them.
    pub model_limits: Vec<ModelUsageLimit>,
    pub credits_balance: Option<String>,
    pub credits_unlimited: bool,
    /// When the figures were fetched, not when they were last asked for.
    pub last_refreshed_at_ms: i64,
    /// The figures are from an earlier request; `error_code` says why.
    pub stale: bool,
    /// Stable i18n key suffix, e.g. "noCredentials". Translated by the UI.
    pub error_code: Option<String>,
    /// Untranslated technical detail, shown only as a secondary line.
    pub error_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct UsageError {
    code: &'static str,
    detail: Option<String>,
    /// Set for a 429: the wait the provider asked for, if it named one.
    retry_after_ms: Option<i64>,
}

impl UsageError {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            detail: None,
            retry_after_ms: None,
        }
    }

    fn with_detail(code: &'static str, detail: impl ToString) -> Self {
        Self {
            detail: Some(detail.to_string()),
            ..Self::new(code)
        }
    }

    /// Whether the last figures still describe the account that is logged in.
    fn keeps_last_figures(&self) -> bool {
        !matches!(self.code, "noCredentials" | "noSubscriptionLimits")
    }
}

/// Last good figures and 429 backoff of one provider.
#[derive(Debug, Default)]
struct UsageCache {
    last_good: Option<RunnerUsageSnapshot>,
    blocked_until_ms: i64,
}

impl UsageCache {
    /// `fetch` is skipped while a 429 backoff is running.
    fn refresh(
        &mut self,
        runner_type: &str,
        now: i64,
        fetch: impl FnOnce() -> Result<RunnerUsageSnapshot, UsageError>,
    ) -> RunnerUsageSnapshot {
        let result = if now < self.blocked_until_ms {
            Err(UsageError::new("rateLimited"))
        } else {
            fetch()
        };

        let error = match result {
            Ok(mut snapshot) => {
                snapshot.runner_type = runner_type.to_string();
                snapshot.last_refreshed_at_ms = now;
                self.last_good = Some(snapshot.clone());
                return snapshot;
            }
            Err(error) => error,
        };

        if let Some(wait) = error.retry_after_ms {
            self.blocked_until_ms = now + wait.clamp(MIN_BACKOFF_MS, MAX_BACKOFF_MS);
        }
        if !error.keeps_last_figures() {
            self.last_good = None;
        }

        let stale = self.last_good.is_some();
        let code = match error.code {
            "rateLimited" if !stale => "rateLimitedNoData",
            code => code,
        };
        RunnerUsageSnapshot {
            stale,
            error_code: Some(code.to_string()),
            error_detail: error.detail,
            ..self.last_good.clone().unwrap_or_else(|| RunnerUsageSnapshot {
                runner_type: runner_type.to_string(),
                last_refreshed_at_ms: now,
                ..Default::default()
            })
        }
    }
}

static CLAUDE_CACHE: Mutex<UsageCache> = Mutex::new(EMPTY_CACHE);
static CODEX_CACHE: Mutex<UsageCache> = Mutex::new(EMPTY_CACHE);
const EMPTY_CACHE: UsageCache = UsageCache {
    last_good: None,
    blocked_until_ms: 0,
};

/// Sends a usage request and parses the JSON body.
fn request_usage(request: reqwest::blocking::RequestBuilder) -> Result<Value, UsageError> {
    let response = request
        .header("Accept", "application/json")
        .header("User-Agent", "Code-Bar")
        .send()
        .map_err(|err| UsageError::with_detail("requestFailed", err))?;

    let status = response.status();
    if !status.is_success() {
        let code = match status.as_u16() {
            401 => "unauthorized",
            429 => "rateLimited",
            _ => "requestFailed",
        };
        let retry_after_ms = (code == "rateLimited").then(|| {
            response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<i64>().ok())
                .map_or(0, |seconds| seconds.saturating_mul(1000))
        });
        return Err(UsageError {
            retry_after_ms,
            ..UsageError::with_detail(code, status)
        });
    }
    response
        .json()
        .map_err(|err| UsageError::with_detail("responseUnreadable", err))
}

/// Reads a CLI's credentials file. A missing file means "not logged in".
fn read_credentials(runner_type: &str, file_name: &str) -> Result<Value, UsageError> {
    let path = resolve_provider_file_path(runner_type, file_name)
        .ok_or_else(|| UsageError::new("noCredentials"))?;
    let text = std::fs::read_to_string(&path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => UsageError::new("noCredentials"),
        _ => UsageError::with_detail("credentialsUnreadable", err),
    })?;
    // The parse error is not passed on: it could quote part of the file.
    serde_json::from_str(&text).map_err(|_| UsageError::new("credentialsUnreadable"))
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse the RFC 3339 timestamps returned by the OAuth usage endpoint
/// (e.g. `2026-09-12T20:50:00.364745+00:00`, also accepts a `Z` suffix)
/// into epoch milliseconds. Fractional seconds are ignored.
fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() < 19 {
        return None;
    }

    let num = |range: std::ops::Range<usize>| value.get(range)?.parse::<i64>().ok();
    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut millis =
        (days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second) * 1_000;

    // Skip optional fractional seconds, then read the offset.
    let mut index = 19;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while bytes.get(index).map(|b| b.is_ascii_digit()).unwrap_or(false) {
            index += 1;
        }
    }

    match bytes.get(index) {
        None | Some(b'Z') | Some(b'z') => {}
        Some(sign @ (b'+' | b'-')) => {
            let offset_hour = num(index + 1..index + 3)?;
            let offset_minute = num(index + 4..index + 6)?;
            let offset = (offset_hour * 60 + offset_minute) * 60 * 1_000;
            if *sign == b'+' {
                millis -= offset;
            } else {
                millis += offset;
            }
        }
        _ => return None,
    }

    Some(millis)
}

// ── Codex ────────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
struct CodexUsageResponse {
    plan_type: Option<String>,
    rate_limit: Option<CodexRateLimit>,
    credits: Option<CodexCredits>,
}

#[derive(Debug, serde::Deserialize)]
struct CodexRateLimit {
    primary_window: Option<CodexWindow>,
    secondary_window: Option<CodexWindow>,
}

#[derive(Debug, serde::Deserialize)]
struct CodexWindow {
    used_percent: Option<f64>,
    reset_at: Option<i64>,
    limit_window_seconds: Option<i64>,
}

#[derive(Debug, serde::Deserialize)]
struct CodexCredits {
    unlimited: Option<bool>,
    balance: Option<serde_json::Value>,
}

fn fetch_codex_usage() -> Result<RunnerUsageSnapshot, UsageError> {
    let credentials = read_credentials("codex", "auth.json")?;
    let token = |name: &str| {
        credentials
            .pointer(&format!("/tokens/{name}"))
            .and_then(Value::as_str)
            .unwrap_or("")
    };
    if token("access_token").is_empty() {
        return Err(UsageError::new("noCredentials"));
    }

    let client = http_client().map_err(|err| UsageError::with_detail("requestFailed", err))?;
    let body = request_usage(
        client
            .get("https://chatgpt.com/backend-api/wham/usage")
            .bearer_auth(token("access_token"))
            .header("ChatGPT-Account-Id", token("account_id")),
    )?;
    parse_codex_usage(body)
}

fn parse_codex_usage(body: Value) -> Result<RunnerUsageSnapshot, UsageError> {
    let parsed: CodexUsageResponse = serde_json::from_value(body)
        .map_err(|err| UsageError::with_detail("responseUnreadable", err))?;

    let window = |window: Option<&CodexWindow>| {
        (
            window.and_then(|w| w.used_percent),
            window.and_then(|w| w.reset_at).map(|seconds| seconds * 1000),
        )
    };
    let label = |window: Option<&CodexWindow>| {
        let hours = window?.limit_window_seconds.filter(|seconds| *seconds >= 3600)? / 3600;
        Some(if hours < 24 { format!("{hours}h") } else { format!("{}d", hours / 24) })
    };
    let limits = parsed.rate_limit.as_ref();
    let (five_hour, five_hour_reset) = window(limits.and_then(|l| l.primary_window.as_ref()));
    let (seven_day, seven_day_reset) = window(limits.and_then(|l| l.secondary_window.as_ref()));
    let credits = parsed.credits.as_ref();

    let snapshot = RunnerUsageSnapshot {
        plan: parsed.plan_type,
        five_hour_used_percent: five_hour,
        five_hour_resets_at_ms: five_hour_reset,
        five_hour_label: label(limits.and_then(|l| l.primary_window.as_ref())),
        seven_day_label: label(limits.and_then(|l| l.secondary_window.as_ref())),
        seven_day_used_percent: seven_day,
        seven_day_resets_at_ms: seven_day_reset,
        credits_balance: credits.and_then(|c| c.balance.as_ref()).map(|balance| {
            balance
                .as_str()
                .map_or_else(|| balance.to_string(), ToString::to_string)
        }),
        credits_unlimited: credits.and_then(|c| c.unlimited).unwrap_or(false),
        ..Default::default()
    };
    if five_hour.is_none()
        && seven_day.is_none()
        && snapshot.credits_balance.is_none()
        && !snapshot.credits_unlimited
    {
        return Err(UsageError::new("responseUnreadable"));
    }
    Ok(snapshot)
}

// ── Claude Code ──────────────────────────────────────────────────────

#[derive(Debug, PartialEq)]
struct ClaudeLogin {
    token: String,
    plan: Option<String>,
}

/// Reads the login the Claude CLI keeps in `.credentials.json`.
///
/// Code Bar never refreshes the token: the refresh token is single-use, so doing that
/// here could log the CLI out. An expired one is reported instead.
fn parse_claude_login(credentials: &Value, now: i64) -> Result<ClaudeLogin, UsageError> {
    let oauth = credentials.get("claudeAiOauth");
    let field = |name: &str| {
        oauth
            .and_then(|oauth| oauth.get(name))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    let token = field("accessToken").ok_or_else(|| UsageError::new("noCredentials"))?;
    let expires_at = oauth
        .and_then(|oauth| oauth.get("expiresAt"))
        .and_then(Value::as_i64);
    if expires_at.is_some_and(|expires_at| expires_at <= now) {
        return Err(UsageError::new("tokenExpired"));
    }
    Ok(ClaudeLogin {
        token,
        plan: field("subscriptionType"),
    })
}

/// Query the OAuth usage endpoint the Claude CLI itself uses. It costs no tokens.
///
/// Verified on 2026-09-12 against Claude Code 2.1.269 and a live `max` subscription:
/// the response has `five_hour` / `seven_day` objects carrying `utilization` (0..=100)
/// and an RFC 3339 `resets_at`.
///
/// There is deliberately no fallback to `POST /v1/messages` for API-key users: that is
/// a billable request, and API-key traffic carries no subscription limits anyway.
fn fetch_claude_usage(now: i64) -> Result<RunnerUsageSnapshot, UsageError> {
    let login = read_credentials("claude-code", ".credentials.json")
        .and_then(|credentials| parse_claude_login(&credentials, now))
        .map_err(|error| {
            let has_api_key =
                std::env::var("ANTHROPIC_API_KEY").is_ok_and(|key| !key.trim().is_empty());
            if error.code == "noCredentials" && has_api_key {
                UsageError::new("noSubscriptionLimits")
            } else {
                error
            }
        })?;

    // Deliberately NOT honouring ANTHROPIC_BASE_URL: it redirects model inference to a
    // proxy, while this is an account API that such proxies do not implement.
    let client = http_client().map_err(|err| UsageError::with_detail("requestFailed", err))?;
    let body = request_usage(
        client
            .get("https://api.anthropic.com/api/oauth/usage")
            .bearer_auth(&login.token)
            .header("anthropic-beta", "oauth-2025-04-20"),
    )?;
    Ok(RunnerUsageSnapshot {
        plan: login.plan,
        ..parse_claude_usage(&body)?
    })
}

fn parse_claude_usage(body: &Value) -> Result<RunnerUsageSnapshot, UsageError> {
    // A window is null while it does not apply to the plan.
    let window = |value: &Value| {
        let used = value.get("utilization")?.as_f64()?;
        let resets_at = value
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms);
        Some((used, resets_at))
    };
    let five_hour = body.get("five_hour").and_then(window);
    let seven_day = body.get("seven_day").and_then(window);
    if five_hour.is_none() && seven_day.is_none() {
        return Err(UsageError::new("responseUnreadable"));
    }

    let model_limits = ["opus", "sonnet"]
        .into_iter()
        .filter_map(|model| {
            let (used_percent, resets_at_ms) =
                body.get(format!("seven_day_{model}")).and_then(window)?;
            Some(ModelUsageLimit {
                model: model.to_string(),
                used_percent,
                resets_at_ms,
            })
        })
        .collect();

    Ok(RunnerUsageSnapshot {
        five_hour_used_percent: five_hour.map(|(used, _)| used),
        five_hour_resets_at_ms: five_hour.and_then(|(_, resets_at)| resets_at),
        seven_day_used_percent: seven_day.map(|(used, _)| used),
        seven_day_resets_at_ms: seven_day.and_then(|(_, resets_at)| resets_at),
        model_limits,
        ..Default::default()
    })
}

fn refresh_runner_usage_sync(runner_type: String) -> RunnerUsageSnapshot {
    let now = now_ms();
    let lock = |cache: &'static Mutex<UsageCache>| {
        cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    };
    if runner_type.trim().eq_ignore_ascii_case("codex") {
        lock(&CODEX_CACHE).refresh("codex", now, fetch_codex_usage)
    } else {
        lock(&CLAUDE_CACHE).refresh("claude-code", now, || fetch_claude_usage(now))
    }
}

#[tauri::command]
pub async fn refresh_runner_usage(runner_type: String) -> Result<RunnerUsageSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || refresh_runner_usage_sync(runner_type))
        .await
        .map_err(|error| format!("usage refresh task failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    fn good() -> Result<RunnerUsageSnapshot, UsageError> {
        parse_claude_usage(&json!({
            "five_hour": { "utilization": 12.5, "resets_at": "2026-09-12T20:50:00Z" },
            "seven_day": { "utilization": 40, "resets_at": null },
        }))
    }

    fn rate_limited(retry_after_ms: i64) -> UsageError {
        UsageError {
            retry_after_ms: Some(retry_after_ms),
            ..UsageError::new("rateLimited")
        }
    }

    #[test]
    fn parses_windows_and_optional_model_limits() {
        let snapshot = parse_claude_usage(&json!({
            "five_hour": { "utilization": 12.5, "resets_at": "2026-09-12T20:50:00Z" },
            "seven_day": null,
            "seven_day_opus": { "utilization": 70.0, "resets_at": "2026-09-12T20:50:00Z" },
            "seven_day_sonnet": null,
            "limits": [{ "anything": true }],
        }))
        .unwrap();
        assert_eq!(snapshot.five_hour_used_percent, Some(12.5));
        assert_eq!(snapshot.five_hour_resets_at_ms, Some(1_789_246_200_000));
        assert_eq!(snapshot.seven_day_used_percent, None);
        assert_eq!(snapshot.model_limits.len(), 1);
        assert_eq!(snapshot.model_limits[0].model, "opus");
    }

    #[test]
    fn unknown_response_shapes_are_errors() {
        for body in [
            json!({}),
            json!([]),
            json!({ "five_hour": null, "seven_day": null }),
            json!({ "five_hour": { "used": 3 } }),
        ] {
            assert_eq!(parse_claude_usage(&body).unwrap_err().code, "responseUnreadable");
        }
        assert_eq!(parse_codex_usage(json!({})).unwrap_err().code, "responseUnreadable");

        let other = parse_codex_usage(json!({
            "rate_limit": { "primary_window": { "used_percent": 5, "limit_window_seconds": 2_592_000 } },
        }));
        assert_eq!(other.unwrap().five_hour_label.as_deref(), Some("30d"));
        let unlimited = json!({ "credits": { "unlimited": true, "balance": null } });
        assert!(parse_codex_usage(unlimited).unwrap().credits_unlimited);
    }

    #[test]
    fn reads_login_and_detects_expiry() {
        let credentials = |expires_at: i64| {
            json!({ "claudeAiOauth": {
                "accessToken": "token", "expiresAt": expires_at, "subscriptionType": "max",
            }})
        };
        let login = parse_claude_login(&credentials(NOW + 1), NOW).unwrap();
        assert_eq!(login.plan.as_deref(), Some("max"));
        let code = |value: &Value| parse_claude_login(value, NOW).unwrap_err().code;
        assert_eq!(code(&credentials(NOW)), "tokenExpired");
        assert_eq!(code(&json!({})), "noCredentials");
        assert_eq!(code(&json!({ "claudeAiOauth": { "accessToken": " " } })), "noCredentials");
    }

    #[test]
    fn errors_keep_the_last_figures_with_their_age() {
        let mut cache = UsageCache::default();
        cache.refresh("claude-code", NOW, good);
        for code in ["unauthorized", "tokenExpired", "requestFailed", "responseUnreadable"] {
            let later = NOW + 10 * MINUTE_MS;
            let snapshot = cache.refresh("claude-code", later, || Err(UsageError::new(code)));
            assert!(snapshot.stale);
            assert_eq!(snapshot.five_hour_used_percent, Some(12.5));
            assert_eq!(snapshot.last_refreshed_at_ms, NOW);
            assert_eq!(snapshot.error_code.as_deref(), Some(code));
        }
        let snapshot = cache.refresh("claude-code", NOW + 1, good);
        assert!(!snapshot.stale && snapshot.error_code.is_none());
    }

    #[test]
    fn logging_out_drops_the_last_figures() {
        let mut cache = UsageCache::default();
        cache.refresh("claude-code", NOW, good);
        let snapshot =
            cache.refresh("claude-code", NOW, || Err(UsageError::new("noCredentials")));
        assert!(!snapshot.stale);
        assert_eq!(snapshot.five_hour_used_percent, None);
    }

    #[test]
    fn rate_limit_backs_off_for_at_least_five_minutes() {
        let mut cache = UsageCache::default();
        let first = cache.refresh("claude-code", NOW, || Err(rate_limited(0)));
        assert_eq!(first.error_code.as_deref(), Some("rateLimitedNoData"));

        let early = NOW + MIN_BACKOFF_MS - 1;
        cache.refresh("claude-code", early, || panic!("must not ask during backoff"));
        let after = cache.refresh("claude-code", NOW + MIN_BACKOFF_MS, good);
        assert!(after.error_code.is_none());

        let later = NOW + 2 * MIN_BACKOFF_MS;
        let limited = cache.refresh("claude-code", later, || Err(rate_limited(i64::MAX)));
        assert!(limited.stale);
        assert_eq!(limited.error_code.as_deref(), Some("rateLimited"));
        assert_eq!(cache.blocked_until_ms, later + MAX_BACKOFF_MS);
    }

    #[test]
    fn parses_epoch() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    }

    #[test]
    fn parses_fractional_seconds_and_zero_offset() {
        // Shape returned by the live OAuth usage endpoint.
        assert_eq!(
            parse_rfc3339_ms("2026-09-12T20:50:00.364745+00:00"),
            Some(1_789_246_200_000)
        );
    }

    #[test]
    fn applies_non_zero_offset() {
        let utc = parse_rfc3339_ms("2026-09-12T20:50:00Z").unwrap();
        // +02:00 means the same wall clock is two hours earlier in UTC.
        assert_eq!(
            parse_rfc3339_ms("2026-09-12T22:50:00+02:00"),
            Some(utc)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-09-12T18:50:00-02:00"),
            Some(utc)
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_rfc3339_ms("not a timestamp"), None);
        assert_eq!(parse_rfc3339_ms(""), None);
    }
}
