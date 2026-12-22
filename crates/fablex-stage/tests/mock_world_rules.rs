//! The made-up world the gameplay test mods run in keeps its own rules, and Lua mods reach
//! it through the address library as they would reach the real game.

mod mock_world;

use std::collections::BTreeSet;
use std::fs;
use std::sync::{Arc, Mutex};

use fablex_addrlib::Addressing;
use fablex_bridge_api::{EngineBridge, MockEngineBridge};
use fablex_scene::{ModManifest, ResolvedMod};
use fablex_script::{ModVmStatus, ScriptHost, ScriptHostOptions};
use mock_world::{ids, World, HERO};

/// Arguments of every call to one of the world's functions, as a hook sees them.
struct Seen(Arc<Mutex<Vec<Vec<i64>>>>);

impl Seen {
    fn on(world: &World, id: &str) -> Self {
        let seen = Self(Arc::default());
        let sink = Arc::clone(&seen.0);
        world
            .hook_scripted(
                "watcher",
                world.resolve_id(id).unwrap(),
                0,
                world.prototype(id).unwrap(),
                Arc::new(move |args, original| {
                    let args_seen = args.iter().map(|a| a.as_raw_u64() as i64).collect();
                    sink.lock().unwrap().push(args_seen);
                    original(args)
                }),
            )
            .unwrap();
        seen
    }
    /// What was seen since the last call.
    fn take(&self) -> Vec<Vec<i64>> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

fn frames(world: &World, count: usize) {
    for _ in 0..count {
        world.next_frame();
    }
}

/// IDs of everyone loaded.
fn people(world: &World) -> Vec<i64> {
    (0..world.call("bench.people.count", &[]))
        .map(|i| world.call("bench.people.id", &[world.call("bench.people.at", &[i])]))
        .collect()
}

#[test]
fn every_function_has_its_own_made_up_id_and_can_be_called() {
    let ids = ids();
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
    let world = World::new();
    for id in ids {
        assert!(id.starts_with("bench."), "{id}");
        // Nonsense arguments are refused, never a panic.
        for nonsense in [-1, 0, 7, i64::from(i32::MAX)] {
            let args = vec![nonsense; world.prototype(id).unwrap().args.len()];
            world.call(id, &args);
        }
    }
}

#[test]
fn one_hit_is_one_damage_event_and_one_death_is_one_death_event() {
    let w = World::new();
    let damage = Seen::on(&w, "bench.combat.on_damage");
    let deaths = Seen::on(&w, "bench.combat.on_death");
    let a = w.call("bench.combat.spawn", &[1, 50]);
    let b = w.call("bench.combat.spawn", &[1, 50]);
    assert_eq!(w.call("bench.combat.attack", &[HERO, a]), 10);
    assert_eq!(damage.take(), [[HERO, a, 10, 1]]);
    assert_eq!(w.call("bench.combat.charged_attack", &[]), 2);
    assert_eq!(damage.take().len(), 2);
    for defence in [1, 2] {
        w.call("bench.combat.defend", &[defence]);
        assert_eq!(w.call("bench.combat.attack", &[a, HERO]), 0);
    }
    assert!(damage.take().is_empty());
    assert_eq!(w.call("bench.combat.attack", &[a, HERO]), 10);
    assert!(deaths.take().is_empty());
    w.call("bench.combat.finisher", &[b]);
    w.call("bench.combat.finisher", &[b]);
    assert_eq!(deaths.take(), [[b, HERO]]);
    assert_eq!(w.call("bench.progress.experience", &[]), 40);
}

#[test]
fn armour_stops_arrows_and_a_weak_spot_counts_once() {
    let w = World::new();
    w.call("bench.combat.set_damage_percent", &[200]);
    let armoured = w.call("bench.combat.spawn", &[2, 100]);
    let boss = w.call("bench.combat.spawn", &[4, 300]);
    assert_eq!(w.call("bench.combat.shoot", &[armoured, 4]), 0);
    assert_eq!(w.call("bench.combat.shoot", &[boss, 1]), 16);
    assert_eq!(w.call("bench.combat.shoot", &[boss, 4]), 32);
    let mut phases = Vec::new();
    while w.call("bench.combat.alive", &[boss]) == 1 {
        phases.push(w.call("bench.combat.phase", &[boss]));
        w.call("bench.combat.attack", &[HERO, boss]);
    }
    phases.dedup();
    assert_eq!(phases, [1, 2, 3]);
}

#[test]
fn a_body_has_one_owner_and_keeps_its_id() {
    let w = World::new();
    let body = w.call("bench.combat.spawn", &[1, 50]);
    let wraiths = [0; 2].map(|_| w.call("bench.combat.spawn", &[3, 20]));
    assert_eq!(w.call("bench.combat.sever_limb", &[body]), 1);
    assert_eq!(w.call("bench.combat.possess", &[wraiths[0], body]), 1);
    assert_eq!(w.call("bench.combat.possess", &[wraiths[1], body]), 0);
    assert_eq!(w.call("bench.combat.possessed_by", &[body]), wraiths[0]);
    w.call("bench.combat.finisher", &[wraiths[0]]);
    assert_eq!(w.call("bench.combat.possessed_by", &[body]), 0);
    assert_eq!(w.call("bench.combat.limbs", &[body]), 3);
}

#[test]
fn spells_cool_down_and_wear_off() {
    let w = World::new();
    let casts = Seen::on(&w, "bench.magic.on_cast");
    let cooldowns = Seen::on(&w, "bench.magic.on_cooldown");
    let enemy = w.call("bench.combat.spawn", &[1, 100]);
    // Lift: the second press lets go and is no cast.
    assert_eq!(w.call("bench.magic.cast", &[2, enemy, 0]), 1);
    assert_eq!(w.call("bench.magic.lifted", &[enemy]), 1);
    assert_eq!(w.call("bench.magic.cast", &[2, enemy, 0]), 0);
    assert_eq!(w.call("bench.magic.lifted", &[enemy]), 0);
    assert_eq!(casts.take(), [[2, 4, 0]]);
    // A new spell does not end the cooldown.
    w.call("bench.magic.equip", &[2, 1]);
    assert_eq!(w.call("bench.magic.cast", &[2, enemy, 0]), 0);
    frames(&w, 30);
    assert_eq!(cooldowns.take(), [[2, 1], [2, 0]]);
    assert_eq!(w.call("bench.magic.cast", &[2, enemy, 1]), 1);
    assert_eq!(w.call("bench.combat.health", &[enemy]), 70);
    // Befowl hides the replaced body and gives it back.
    w.call("bench.looks.set", &[enemy, 1, 5]);
    w.call("bench.magic.cast", &[3, enemy, 0]);
    assert_eq!(w.call("bench.looks.visible_body", &[enemy]), 0);
    frames(&w, 60);
    assert_eq!(w.call("bench.looks.visible_body", &[enemy]), 5);
    // Healing stops at the most.
    w.call("bench.combat.set_health", &[HERO, 90]);
    w.call("bench.magic.cast", &[4, HERO, 0]);
    assert_eq!(w.call("bench.combat.health", &[HERO]), 100);
}

#[test]
fn people_keep_their_id_but_not_their_handle() {
    let w = World::new();
    let before = people(&w);
    let handle = w.call("bench.people.find", &[before[0]]);
    w.call("bench.save.save", &[1]);
    w.call("bench.area.travel", &[2]);
    assert!(people(&w).iter().all(|id| !before.contains(id)));
    assert_eq!(w.call("bench.people.id", &[handle]), 0);
    w.call("bench.area.travel", &[1]);
    w.call("bench.clock.advance", &[24]);
    assert_eq!(people(&w), before);
    w.call("bench.save.load", &[1]);
    assert_eq!(people(&w), before);
}

#[test]
fn routines_stop_while_paused() {
    let w = World::new();
    let worker = people(&w)[0];
    let place = || w.call("bench.people.place", &[worker]);
    w.call("bench.clock.advance", &[2]);
    assert_eq!(place(), 2);
    w.call("bench.people.pause", &[worker, 1]);
    w.call("bench.people.move", &[worker, 3]);
    w.call("bench.clock.advance", &[12]);
    assert_eq!(place(), 3);
    w.call("bench.people.pause", &[worker, 0]);
    w.call("bench.clock.advance", &[1]);
    assert_eq!(place(), 1);
}

#[test]
fn a_town_has_six_labels_and_its_own_opinion() {
    let w = World::new();
    let labels = Seen::on(&w, "bench.reputation.on_label");
    let who = people(&w);
    w.call("bench.reputation.deed", &[who[0], -3]);
    assert_eq!(w.call("bench.reputation.score", &[1]), -3);
    assert_eq!(w.call("bench.reputation.score", &[2]), 0);
    assert_eq!(w.call("bench.people.opinion", &[who[0]]), -6);
    assert_eq!(w.call("bench.people.opinion", &[who[1]]), 0);
    for label in 1..=7 {
        w.call("bench.reputation.add_label", &[1, label]);
    }
    assert_eq!(labels.take().last().unwrap(), &[1, 1, 7]);
    w.call("bench.reputation.town_crier", &[1, 4, 8]);
    assert_eq!(labels.take(), [[1, 4, 8]]);
    let now: Vec<i64> = (0..w.call("bench.reputation.label_count", &[1]))
        .map(|i| w.call("bench.reputation.label", &[1, i]))
        .collect();
    assert_eq!(now, [2, 3, 8, 5, 6, 7]);
}

#[test]
fn a_fine_clears_the_bounty_and_a_load_brings_everything_back() {
    let w = World::new();
    let guards = Seen::on(&w, "bench.crime.on_guards");
    let who = people(&w)[1];
    let all = |w: &World| {
        [
            w.call("bench.hero.gold", &[]),
            w.call("bench.crime.bounty", &[1]),
            w.call("bench.people.opinion", &[who]),
            w.call("bench.reputation.label_count", &[1]),
        ]
    };
    w.call("bench.crime.commit", &[1, 1]);
    assert_eq!(guards.take(), [[1, 1]]);
    assert_eq!(all(&w), [1000, 50, -20, 1]);
    w.call("bench.save.save", &[1]);
    w.call("bench.crime.pay", &[1]);
    assert_eq!(all(&w), [950, 0, -20, 0]);
    assert_eq!(w.call("bench.crime.pay", &[1]), 0);
    w.call("bench.save.load", &[1]);
    assert_eq!(all(&w), [1000, 50, -20, 1]);
}

#[test]
fn only_grown_ups_marry_and_a_spouse_moves_in() {
    let w = World::new();
    let relations = Seen::on(&w, "bench.family.on_relation");
    let who = people(&w);
    let child = who[3];
    assert_eq!(w.call("bench.people.is_child", &[child]), 1);
    assert_eq!(w.call("bench.family.next_step", &[child]), 0);
    assert_eq!(w.call("bench.combat.finisher", &[child]), 0);
    let spouse = who[1];
    for _ in 0..4 {
        w.call("bench.family.next_step", &[spouse]);
    }
    assert_eq!(
        relations.take(),
        [[spouse, 0, 1], [spouse, 1, 2], [spouse, 2, 3]]
    );
    let own_child = w.call("bench.family.add_child", &[spouse]);
    w.call("bench.property.buy", &[14]);
    assert_eq!(w.call("bench.property.live_in", &[14]), 1);
    assert_eq!(w.call("bench.people.home", &[spouse]), 14);
    assert_eq!(w.call("bench.people.home", &[own_child]), 14);
    assert_eq!(w.call("bench.property.tenant", &[14]), 0);
    w.call("bench.family.divorce", &[spouse]);
    assert_eq!(w.call("bench.people.home", &[spouse]), 0);
    assert_eq!(w.call("bench.family.spouses", &[1]), 0);
}

#[test]
fn rent_and_profit_come_once_a_day() {
    let w = World::new();
    let rents = Seen::on(&w, "bench.property.on_rent");
    let who = people(&w);
    w.call("bench.property.buy", &[12]);
    w.call("bench.business.buy", &[11]);
    w.call("bench.business.hire", &[11, who[1], 30]);
    assert_eq!(w.call("bench.hero.gold", &[]), 500);
    w.call("bench.clock.advance", &[48]);
    assert_eq!(rents.take(), [[12, who[1], 10], [12, who[1], 10]]);
    assert_eq!(w.call("bench.hero.gold", &[]), 520);
    // Two days of 10 x (10 + 2 staff x 2) minus wages of 20 and 30.
    assert_eq!(w.call("bench.business.empty_chest", &[11]), 180);
    assert_eq!(w.call("bench.business.empty_chest", &[11]), 0);
    w.call("bench.property.evict", &[12]);
    w.call("bench.clock.advance", &[24]);
    assert!(rents.take().is_empty());
}

#[test]
fn a_death_closes_every_record_and_a_stranger_moves_in() {
    let w = World::new();
    let who = people(&w)[0];
    let child = people(&w)[3];
    w.call("bench.property.buy", &[11]);
    w.call("bench.business.buy", &[11]);
    let staff = Seen::on(&w, "bench.business.on_staff");
    w.call("bench.combat.finisher", &[who]);
    assert_eq!(staff.take(), [[11, who, 0]]);
    assert_eq!(w.call("bench.property.tenant", &[11]), 0);
    assert_eq!(w.call("bench.business.staff", &[11]), 0);
    assert_eq!(w.call("bench.family.parent", &[child]), 0);
    assert_eq!(w.call("bench.crime.bounty", &[1]), 500);
    assert!(!people(&w).contains(&who));
    w.call("bench.clock.advance", &[72]);
    let newcomer = w.call("bench.property.tenant", &[11]);
    assert!(newcomer > who && newcomer != child);
}

#[test]
fn shops_and_jobs_pay_exactly() {
    let w = World::new();
    let gold = || w.call("bench.hero.gold", &[]);
    assert_eq!(w.call("bench.shops.buy", &[11, 2]), 1);
    assert_eq!(w.call("bench.shops.buy", &[11, 2]), 0);
    assert_eq!((gold(), w.call("bench.shops.stock", &[21, 2])), (850, 1));
    w.call("bench.shops.sell", &[11, 2]);
    assert_eq!(gold(), 925);
    w.call("bench.reputation.deed", &[people(&w)[0], -1]);
    assert_eq!(w.call("bench.shops.price", &[11, 1]), 36);
    assert_eq!(w.call("bench.shops.price", &[21, 1]), 20);
    w.call("bench.jobs.start", &[1]);
    w.call("bench.jobs.strike", &[100]);
    w.call("bench.save.save", &[1]);
    w.call("bench.jobs.leave", &[]);
    assert_eq!(gold(), 925);
    w.call("bench.save.load", &[1]);
    w.call("bench.jobs.strike", &[50]);
    assert_eq!(w.call("bench.jobs.finish", &[]), 35);
    assert_eq!(w.call("bench.jobs.start", &[1]), 0);
    w.call("bench.clock.advance", &[24]);
    assert_eq!(w.call("bench.jobs.start", &[1]), 1);
}

#[test]
fn the_story_moves_on_once() {
    let w = World::new();
    let stages = Seen::on(&w, "bench.story.on_stage");
    w.call("bench.story.advance", &[]);
    w.call("bench.story.advance", &[]);
    w.call("bench.save.save", &[1]);
    w.call("bench.save.load", &[1]);
    assert_eq!(stages.take(), [[1], [2]]);
    assert_eq!(w.call("bench.story.choose", &[2]), 1);
    assert_eq!(w.call("bench.story.choose", &[1]), 0);
    assert_eq!(w.call("bench.story.open_door", &[]), 1);
    assert_eq!(w.call("bench.story.open_door", &[]), 0);
    // Growing up drops the child's body and every handle to it.
    let child = w.call("bench.hero.handle", &[]);
    w.call("bench.looks.set", &[HERO, 1, 5]);
    w.call("bench.looks.set", &[HERO, 3, 6]);
    assert_eq!(w.call("bench.story.grow_up", &[]), 1);
    assert_ne!(w.call("bench.hero.handle", &[]), child);
    assert_eq!(w.call("bench.looks.get", &[HERO, 1]), 0);
    assert_eq!(w.call("bench.looks.get", &[HERO, 3]), 6);
    // The story may defeat a hero in god mode.
    w.call("bench.combat.set_god_mode", &[1]);
    w.call("bench.story.scripted_defeat", &[]);
    assert_eq!(w.call("bench.combat.health", &[HERO]), 1);
    assert_eq!(w.call("bench.combat.god_mode", &[]), 1);
}

#[test]
fn control_over_the_companion_ends_with_the_companion() {
    let w = World::new();
    let friend = people(&w)[2];
    let leased = || w.call("bench.companion.leased", &[]);
    w.call("bench.companion.join", &[friend]);
    w.call("bench.save.save", &[1]);
    let endings: [(&str, &[i64]); 4] = [
        ("bench.story.cutscene", &[]),
        ("bench.save.load", &[1]),
        ("bench.companion.leave", &[]),
        ("bench.combat.finisher", &[friend]),
    ];
    for (ending, args) in endings {
        w.call("bench.save.load", &[1]);
        w.call("bench.companion.lease", &[]);
        assert_eq!(leased(), 1);
        w.call(ending, args);
        assert_eq!(leased(), 0, "{ending}");
    }
    assert_eq!(w.call("bench.companion.current", &[]), 0);
}

#[test]
fn a_save_in_the_middle_holds_everything_and_a_new_region_changes_no_ids() {
    let w = World::new();
    let before = people(&w);
    let enemy = w.call("bench.combat.spawn", &[1, 100]);
    w.call("bench.magic.cast", &[2, enemy, 0]);
    w.call("bench.save.save", &[1]);
    frames(&w, 100);
    assert_eq!(w.call("bench.magic.lifted", &[enemy]), 0);
    w.call("bench.save.load", &[1]);
    assert_eq!(w.call("bench.magic.cooldown", &[2]), 30);
    frames(&w, 40);
    assert_eq!(w.call("bench.magic.lifted", &[enemy]), 0);
    assert_eq!(w.call("bench.area.travel", &[3]), 0);
    w.call("bench.area.open_region", &[]);
    assert_eq!(people(&w), before);
    assert_eq!(w.call("bench.area.travel", &[3]), 1);
    assert_eq!(w.call("bench.shops.stock", &[31, 3]), 2);
    assert!(people(&w).iter().all(|id| *id > enemy));
}

/// A Lua mod calls the world and hooks what the world does by itself.
#[test]
fn a_lua_mod_calls_and_hooks_the_world() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::new());
    fs::write(
        dir.path().join("manifest.json"),
        r#"{"schema_version":1,"mod_id":"world_user","name":"World user","version":"1.0.0",
            "abi_version":"0.3","author":"FableExt Contributors","license":"MIT",
            "requires_ids":["bench.shops.price","bench.shops.buy","bench.area.town","bench.hero.gold"],
            "tiers":{"scripts":["main.lua"]}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("main.lua"),
        r#"
        fablex.addr.hook("bench.shops.price", function(args, original)
          local ok, town = fablex.addr.call("bench.area.town")
          return original() // 2 + town
        end)
        fablex.events.on("shop", function()
          local ok, bought = fablex.addr.call("bench.shops.buy", 11, 1)
          local _, gold = fablex.addr.call("bench.hero.gold")
          fablex.events.emit("shopped", { ok = ok, bought = bought, gold = gold })
        end)
        "#,
    )
    .unwrap();
    let host = ScriptHost::new(ScriptHostOptions {
        engine_bridge: Arc::new(MockEngineBridge::new()) as Arc<dyn EngineBridge>,
        multiplexer: Arc::new(fablex_scene::CallbackMultiplexer::new()),
        cosave: Arc::new(Mutex::new(fablex_sdk::CoSaveStore::new())),
        config_override_dir: None,
    });
    host.set_addressing(Some(Arc::clone(&world) as Arc<dyn Addressing>));
    let manifest = ModManifest::from_file(&dir.path().join("manifest.json"), None).unwrap();
    let user = ResolvedMod {
        mod_id: manifest.mod_id.clone(),
        priority: 1,
        manifest,
        mod_dir: Some(dir.path().to_path_buf()),
        real_path: None,
        source_mod_name: None,
    };
    host.load_resolved_mods(&[user], None);
    assert_eq!(host.mod_status("world_user"), Some(ModVmStatus::Active));
    // The hook also sees prices the world asks for by itself.
    assert_eq!(world.call("bench.shops.price", &[11, 1]), 11);
    let answer = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&answer);
    host.event_bus()
        .subscribe(
            "test",
            "shopped",
            Arc::new(move |_, payload| *sink.lock().unwrap() = Some(payload.clone())),
        )
        .unwrap();
    host.event_bus()
        .emit("shop", &serde_json::json!({}))
        .unwrap();
    host.run_frame(1.0 / 60.0);
    let answer = answer.lock().unwrap().clone().expect("the mod answered");
    assert_eq!(answer["ok"], true);
    assert_eq!(answer["bought"], 1);
    assert_eq!(answer["gold"], 989);
}

/// A broken world whose function does not exist would break nothing.
#[test]
fn a_broken_world_breaks_only_what_it_names() {
    let mut names: Vec<_> = mock_world::broken::names().collect();
    for name in &names {
        let world = World::broken(name);
        assert!(!world.has_hooks() && world.take_used().is_empty());
        assert_eq!(world.describe(), World::new().describe(), "{name}");
    }
    names.sort_unstable();
    let count = names.len();
    names.dedup();
    assert_eq!(names.len(), count, "two broken worlds share a name");
}
