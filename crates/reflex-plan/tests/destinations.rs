//! The destinations list for Settings: every place data may go.
use reflex_plan::anthropic::{AnthropicConfig, PriceCard};
use reflex_plan::openai::OpenAiConfig;
use reflex_plan::{destinations, DataFlowConfig, DataKind, PlannerConfig, ProviderSetting};
use reflex_types::{Capabilities, PlanBackend};

#[test]
fn nothing_on_means_nowhere() {
    assert!(destinations(&DataFlowConfig::default()).is_empty());
}

#[test]
fn a_local_server_is_labelled_local_and_a_cloud_one_is_not() {
    let local = OpenAiConfig::new("ollama", "http://127.0.0.1:11434/v1", "llama3.2:3b");
    let cfg = DataFlowConfig {
        planner: Some(ProviderSetting::OpenAiCompatible(local.clone())),
        instructions: true,
        ..DataFlowConfig::default()
    };
    let d = destinations(&cfg);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].provider, "ollama");
    assert_eq!(d[0].host, "127.0.0.1:11434");
    assert!(d[0].local);
    assert_eq!(
        d[0].data,
        [
            DataKind::RequestText,
            DataKind::Tree,
            DataKind::AppMap,
            DataKind::Instructions
        ]
    );

    let mut proxy = local;
    proxy.forwards_off_machine = true;
    proxy.prices = PriceCard::listed("claude-haiku-5-5");
    let cfg = DataFlowConfig {
        planner: Some(ProviderSetting::OpenAiCompatible(proxy)),
        ..DataFlowConfig::default()
    };
    assert!(!destinations(&cfg)[0].local, "a forwarding proxy leaves");

    let cfg = DataFlowConfig {
        planner: Some(ProviderSetting::Anthropic(AnthropicConfig::default())),
        recent_requests: true,
        vocabulary: true,
        routine_pick: Some(ProviderSetting::Anthropic(AnthropicConfig::default())),
        spoken_forms: Some(ProviderSetting::Anthropic(AnthropicConfig::default())),
        ..DataFlowConfig::default()
    };
    let d = destinations(&cfg);
    assert_eq!(d.len(), 3);
    assert!(d.iter().all(|x| !x.local && x.host == "api.anthropic.com"));
    assert!(d[0].data.contains(&DataKind::Vocabulary));
    assert!(d[0].data.contains(&DataKind::RecentRequests));
    assert!(!d[0].data.contains(&DataKind::Frames));
    assert_eq!(d[1].purpose, "routine pick");
    assert_eq!(d[1].data, [DataKind::RequestText, DataKind::RoutineList]);
    assert_eq!(d[2].data, [DataKind::AppNames]);
}

#[test]
fn frames_are_listed_only_when_every_switch_allows_them() {
    let realtime = ProviderSetting::Other {
        name: "acme".into(),
        base_url: "wss://rt.example.com/v1".into(),
        capabilities: Capabilities {
            audio: true,
            frames: true,
        },
    };
    let on = DataFlowConfig {
        planner: Some(realtime.clone()),
        planner_config: PlannerConfig::realtime_loop(vec!["notes".into()]),
        backend: PlanBackend::Realtime,
        ..DataFlowConfig::default()
    };
    let d = destinations(&on);
    assert!(d[0].data.contains(&DataKind::Frames));
    assert!(d[0].data.contains(&DataKind::Audio));
    assert_eq!(d[0].host, "rt.example.com");

    let text_backend = DataFlowConfig {
        backend: PlanBackend::Text,
        ..on.clone()
    };
    assert!(!destinations(&text_backend)[0]
        .data
        .contains(&DataKind::Frames));
    let no_frame_apps = DataFlowConfig {
        planner_config: PlannerConfig::realtime_loop(vec![]),
        ..on.clone()
    };
    assert!(!destinations(&no_frame_apps)[0]
        .data
        .contains(&DataKind::Frames));
    let no_apps = DataFlowConfig {
        planner_config: PlannerConfig {
            plan_apps: Some(vec![]),
            ..PlannerConfig::realtime_loop(vec!["notes".into()])
        },
        ..on
    };
    assert!(destinations(&no_apps).is_empty(), "nothing can be planned");
    assert_eq!(DataKind::Frames.label(), "screen frames");
}
