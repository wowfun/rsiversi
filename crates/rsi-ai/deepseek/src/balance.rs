use rsi_ai_protocol::{AccountBalance, ProviderQuota};
use rsi_ai_transport::{HttpRequest, HttpTransport, collect_body};
use rsi_credentials_protocol::SecretValue;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

/// Reads one balance response from the deployment's own endpoint.
pub async fn quota(
    transport: &dyn HttpTransport,
    endpoint: &str,
    key: &SecretValue,
) -> ProviderQuota {
    let url = rsi_ai_openai::endpoint_url(endpoint, "/user/balance");
    let Ok(request) =
        HttpRequest::new(http::Method::GET, url).and_then(|request| request.bearer_auth(key))
    else {
        return ProviderQuota::Unavailable;
    };
    let stop = CancellationToken::new();
    let _cancel = stop.clone().drop_guard();
    let Ok(response) = transport.execute(request, stop).await else {
        return ProviderQuota::Unavailable;
    };
    match response.status {
        401 => ProviderQuota::Expired,
        404 | 405 => ProviderQuota::Unsupported,
        200 => collect_body(response.body, 16 * 1024)
            .await
            .ok()
            .and_then(|bytes| parse(&bytes))
            .unwrap_or(ProviderQuota::Unavailable),
        _ => ProviderQuota::Unavailable,
    }
}

fn parse(bytes: &[u8]) -> Option<ProviderQuota> {
    #[derive(Deserialize)]
    struct Response {
        is_available: bool,
        balance_infos: Vec<Balance>,
    }
    #[derive(Deserialize)]
    struct Balance {
        currency: String,
        total_balance: String,
    }
    let response: Response = serde_json::from_slice(bytes).ok()?;
    if response.balance_infos.is_empty() {
        return None;
    }
    let mut balances = Vec::with_capacity(response.balance_infos.len());
    for Balance {
        currency,
        total_balance,
    } in response.balance_infos
    {
        let amount = total_balance.strip_prefix('-').unwrap_or(&total_balance);
        let digits =
            |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
        if !matches!(currency.as_str(), "CNY" | "USD")
            || total_balance.len() > 64
            || !amount.split_once('.').map_or_else(
                || digits(amount),
                |(whole, fraction)| digits(whole) && digits(fraction),
            )
        {
            return None;
        }
        balances.push(AccountBalance {
            unit: currency,
            remaining: total_balance,
        });
    }
    Some(ProviderQuota::Available {
        sufficient: response.is_available,
        balances,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use rsi_ai_transport::{HttpResponse, TransportError};

    #[test]
    fn preserves_zero_and_precision_and_rejects_partial_or_non_numeric_reports() {
        let response = br#"{"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"0.00"},{"currency":"USD","total_balance":"-0.000000000001","other":"omitted"}]}"#;
        let ProviderQuota::Available {
            sufficient,
            balances,
        } = parse(response).unwrap()
        else {
            panic!()
        };
        assert!(!sufficient);
        assert_eq!(balances[0].remaining, "0.00");
        assert_eq!(balances[1].remaining, "-0.000000000001");
        assert_eq!(balances[1].unit, "USD");
        for invalid in ["", ".", "1.", "0.0.0", "NaN", "-inf", "0 secret"] {
            let value = serde_json::json!({"is_available":true,"balance_infos":[
                {"currency":"CNY","total_balance":"15"},{"currency":"USD","total_balance":invalid}
            ]});
            assert!(parse(&serde_json::to_vec(&value).unwrap()).is_none());
        }
        assert!(parse(br#"{"is_available":false,"balance_infos":[]}"#).is_none());
    }

    #[derive(Debug)]
    struct Probe(u16);
    #[async_trait]
    impl HttpTransport for Probe {
        async fn execute(
            &self,
            request: HttpRequest,
            _: CancellationToken,
        ) -> Result<HttpResponse, TransportError> {
            assert_eq!(request.method(), http::Method::GET);
            assert_eq!(
                request.url().as_str(),
                "https://fixture.invalid/base/user/balance"
            );
            assert_eq!(request.headers()["authorization"], "Bearer probe");
            Ok(HttpResponse {
                status: self.0,
                headers: http::HeaderMap::new(),
                body: Box::pin(futures_util::stream::once(async {
                    Ok(vec![0; 16 * 1024 + 1].into())
                })),
            })
        }
    }

    #[tokio::test]
    async fn authentication_unsupported_and_transport_failures_have_no_balances() {
        for (code, expected) in [
            (401, "expired"),
            (404, "unsupported"),
            (405, "unsupported"),
            (503, "unavailable"),
            (200, "unavailable"),
        ] {
            let result = quota(
                &Probe(code),
                "https://fixture.invalid/base/",
                &SecretValue::new("probe").unwrap(),
            )
            .await;
            assert_eq!(
                serde_json::to_value(result).unwrap(),
                serde_json::json!({"status":expected})
            );
        }
    }
}
