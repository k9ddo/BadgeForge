use anyhow::Result;
use serde_json::json;
use std::time::Duration;

const HYPESQUAD_API_URL: &str = "https://discord.com/api/v9/hypesquad/online";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum House {
    Bravery = 1,
    Brilliance = 2,
    Balance = 3,
}

impl House {
    pub fn name(self) -> &'static str {
        match self {
            House::Bravery => "Bravery",
            House::Brilliance => "Brilliance",
            House::Balance => "Balance",
        }
    }
}

pub async fn set_house(client: &reqwest::Client, token: &str, house: Option<House>) -> Result<(u16, String)> {
    let mut builder = match house {
        Some(h) => client
            .post(HYPESQUAD_API_URL)
            .json(&json!({ "house_id": h as u8 })),
        None => client.delete(HYPESQUAD_API_URL),
    };
    builder = builder
        .header("Authorization", token)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "*/*")
        .header("Origin", "https://discord.com")
        .header("Referer", "https://discord.com/channels/@me");

    for _ in 0..3 {
        let resp = match builder.try_clone() {
            Some(req) => req.send().await,
            None => break,
        };
        match resp {
            Ok(r) => {
                let status = r.status().as_u16();
                let text = r.text().await.unwrap_or_default();
                if status == 429 {
                    let wait = serde_json::from_str::<serde_json::Value>(&text)
                        .ok()
                        .and_then(|v| v.get("retry_after")?.as_f64())
                        .unwrap_or(2.0)
                        .min(30.0)
                        + 0.2;
                    tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                    continue;
                }
                return Ok((status, text));
            }
            Err(e) => return Ok((0, e.to_string())),
        }
    }
    Ok((429, "Still rate limited after retries".to_string()))
}

