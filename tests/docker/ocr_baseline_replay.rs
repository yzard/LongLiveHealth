use longlivehealth::{ocr, provider::Completion};
use serde_json::{Value, json};
#[test]
fn frozen_adapter_replay() {
    let content = include_str!("fixtures/dates-v22.json");
    for (name, mut page) in ["baseline", "baseline-invalid"]
        .into_iter()
        .map(|name| (name, serde_json::from_str::<Value>(content).unwrap()))
    {
        if name.ends_with("invalid") {
            page["observations"][1]["raw_result"] = json!(false);
        }
        let reply = Completion {
            response_body:
                json!({"choices":[{"message":{"content":page.to_string()},"finish_reason":"stop"}]})
                    .to_string(),
            status_code: 200,
        };
        let result = ocr::wrap_completion(reply, "fixture", 1, &[]).unwrap();
        let envelope: Value = serde_json::from_str(&result.response_body).unwrap();
        let path = std::path::PathBuf::from(std::env::var_os("LLH_REPLAY_OUTPUT").unwrap())
            .join(format!("{name}.json"));
        std::fs::write(path, serde_json::to_vec_pretty(&envelope).unwrap()).unwrap();
    }
}
