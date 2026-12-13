use std::sync::{Arc, Mutex};

use fablex_bridge_api::{
    mock::quest::{Outcome, QuestReplay, Route},
    DomainId, FableWorldBridge, HookControl, MockEngineBridge, QuestStageEvent,
};

#[test]
fn only_a_scoped_committed_transition_reaches_world_hooks() {
    let engine = MockEngineBridge::new();
    let world = engine.mock_world();
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&log);
    world
        .register_quest_stage_hook(
            0,
            Arc::new(move |event| {
                sink.lock().unwrap().push(event.clone());
                HookControl::Continue
            }),
        )
        .unwrap();

    let route = Route {
        dispatcher: "fixture.quest",
        selector: 7,
    };
    let mut replay = QuestReplay::new(&engine, route).unwrap();
    let event = |previous_stage, new_stage| QuestStageEvent {
        quest_id: "fixture.story".into(),
        previous_stage,
        new_stage,
    };
    let initial = event(None, 10);
    assert!(!replay
        .observe(route, 1, Outcome::Committed, initial.clone())
        .unwrap());
    engine.set_domain_enabled(DomainId::World, true);
    engine.set_rpg_bridge_available(false);
    assert!(!replay
        .observe(route, 1, Outcome::Committed, initial.clone())
        .unwrap());
    engine.set_rpg_bridge_available(true);
    for other in [
        Route {
            dispatcher: "fixture.ui",
            ..route
        },
        Route {
            selector: 8,
            ..route
        },
    ] {
        assert!(!replay
            .observe(other, 1, Outcome::Committed, initial.clone())
            .unwrap());
    }
    assert_eq!(world.get_quest_stage("fixture.story").unwrap(), None);
    assert!(!replay
        .observe(route, 1, Outcome::Restored, initial)
        .unwrap());
    let accepted = event(Some(10), 20);
    assert!(!replay
        .observe(route, 2, Outcome::Cancelled, accepted.clone())
        .unwrap());
    assert!(!replay
        .observe(route, 3, Outcome::Committed, event(Some(10), 10))
        .unwrap());
    assert!(!replay
        .observe(route, 4, Outcome::Committed, event(Some(5), 20))
        .unwrap());
    assert_eq!(world.get_quest_stage("fixture.story").unwrap(), Some(10));
    assert!(replay
        .observe(route, 5, Outcome::Committed, accepted.clone())
        .unwrap());
    assert_eq!(world.get_quest_stage("fixture.story").unwrap(), Some(20));
    assert!(!replay
        .observe(route, 6, Outcome::Restored, event(Some(20), 10))
        .unwrap());
    assert!(!replay
        .observe(route, 5, Outcome::Committed, accepted.clone())
        .unwrap());
    assert_eq!(world.get_quest_stage("fixture.story").unwrap(), Some(10));
    assert_eq!(*log.lock().unwrap(), [accepted]);
}
