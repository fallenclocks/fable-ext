//! Broken versions of the world. A check of a test mod that cannot fail proves nothing, so
//! each one lists at least one of these in `caught_by` and must fail on it.
//!
//! Most break one function: they run instead of it and decide what still happens.

use super::{combat, town, Function, World, HERO};

/// The unbroken function, with the arguments of this call.
pub(super) struct Normal<'a> {
    pub world: &'a World,
    pub index: usize,
    pub function: &'static Function,
    pub args: &'a [i64],
}

impl Normal<'_> {
    fn run(&self) -> i64 {
        self.run_with(self.args)
    }
    fn run_with(&self, args: &[i64]) -> i64 {
        self.world.run_unbroken(self.index, self.function, args)
    }
    /// Does the work without telling any hook.
    fn silently(&self) -> i64 {
        (self.function.run)(self.world, self.args)
    }
    fn twice(&self) -> i64 {
        self.run();
        self.run()
    }
}

type Break = fn(&World, &[i64], &Normal<'_>) -> i64;

/// The world tells hooks in the wrong order, or only one of them.
pub const HOOKS_REVERSED: &str = "hook_order_reversed";
pub const ONE_HOOK_ONLY: &str = "only_first_hook_called";
/// Removing one mod's hook removes every mod's hooks.
pub(super) const UNHOOK_REMOVES_ALL: &str = "unhook_removes_all";

/// The names of all broken versions.
pub fn names() -> impl Iterator<Item = &'static str> {
    [HOOKS_REVERSED, ONE_HOOK_ONLY, UNHOOK_REMOVES_ALL]
        .into_iter()
        .chain(BROKEN.iter().map(|(name, ..)| *name))
}

pub(super) fn find(name: &str, id: &str) -> Option<Break> {
    BROKEN
        .iter()
        .find(|(n, i, _)| *n == name && *i == id)
        .map(|(.., how)| *how)
}

const TWICE: Break = |_, _, normal| normal.twice();
/// Says it worked and does nothing.
const IGNORED: Break = |_, _, _| 1;

/// `(name, function, what happens instead)`.
const BROKEN: &[(&str, &str, Break)] = &[
    // Combat.
    ("damage_event_twice", "bench.combat.on_damage", TWICE),
    (
        "charged_hits_one",
        "bench.combat.charged_attack",
        |w, _, _| {
            let state = w.state();
            let first = state.actors.iter().find(|(_, x)| x.kind.is_enemy());
            let first = first.map_or(0, |(id, _)| *id);
            drop(state);
            w.call("bench.combat.attack", &[HERO, first])
        },
    ),
    ("defend_ignored", "bench.combat.defend", IGNORED),
    ("death_reported_twice", "bench.combat.on_death", TWICE),
    ("god_mode_ignored", "bench.combat.set_god_mode", IGNORED),
    (
        "arrow_part_lost",
        "bench.combat.on_damage",
        |_, a, normal| normal.run_with(&[a[0], a[1], a[2], 1]),
    ),
    ("armour_pierced", "bench.combat.shoot", |w, a, normal| {
        let stopped = w.state().hero.damage_percent > 100
            && w.state().actors[&a[0]].kind == combat::Kind::Armoured;
        if stopped {
            w.call("bench.combat.on_damage", &[HERO, a[0], 8, a[1]])
        } else {
            normal.run()
        }
    }),
    ("weak_spot_grows", "bench.combat.shoot", |w, a, normal| {
        let extra = a[1] == 4 && w.state().hero.damage_percent > 100;
        normal.run() + if extra { normal.run() } else { 0 }
    }),
    (
        "possession_shared",
        "bench.combat.possess",
        |w, a, _| match w.state().actors.get_mut(&a[1]) {
            Some(body) => {
                body.possessed_by = a[0];
                1
            }
            None => 0,
        },
    ),
    (
        "dead_wraith_keeps_body",
        "bench.combat.on_death",
        |w, a, normal| {
            let owned: Vec<i64> = w
                .state()
                .actors
                .iter()
                .filter(|(_, x)| x.possessed_by == a[0])
                .map(|(id, _)| *id)
                .collect();
            let result = normal.run();
            for body in owned {
                w.state().actors.get_mut(&body).unwrap().possessed_by = a[0];
            }
            result
        },
    ),
    (
        "limb_loss_replaces_enemy",
        "bench.combat.sever_limb",
        |w, a, normal| {
            let result = normal.run();
            let mut state = w.state();
            if let Some(actor) = state.actors.remove(&a[0]) {
                state.add_actor(actor);
            }
            result
        },
    ),
    (
        "boss_skips_a_phase",
        "bench.combat.phase",
        |_, _, normal| match normal.run() {
            2 => 3,
            phase => phase,
        },
    ),
    (
        "dead_enemy_stays_chicken",
        "bench.combat.on_death",
        |w, a, normal| {
            let left = w.state().actors[&a[0]].chicken_for;
            let result = normal.run();
            w.state().actors.get_mut(&a[0]).unwrap().chicken_for = left;
            result
        },
    ),
    // Magic.
    ("cast_event_twice", "bench.magic.on_cast", TWICE),
    ("cooldown_event_twice", "bench.magic.on_cooldown", TWICE),
    (
        "cooldown_end_silent",
        "bench.magic.on_cooldown",
        |_, a, normal| {
            if a[1] == 0 {
                normal.silently()
            } else {
                normal.run()
            }
        },
    ),
    (
        "charged_same_as_quick",
        "bench.magic.cast",
        |_, a, normal| normal.run_with(&[a[0], a[1], 0]),
    ),
    ("second_lift_ignored", "bench.magic.cast", |w, a, normal| {
        if w.state()
            .actors
            .get(&a[1])
            .is_some_and(|x| x.lifted_for > 0)
        {
            0
        } else {
            normal.run()
        }
    }),
    (
        "second_lift_is_a_cast",
        "bench.magic.cast",
        |w, a, normal| {
            let result = normal.run();
            if result == 0 {
                w.call("bench.magic.on_cast", &[a[0], 4, 0]);
            }
            result
        },
    ),
    (
        "swap_clears_cooldown",
        "bench.magic.equip",
        |w, a, normal| {
            let result = normal.run();
            if let Some(slot) = combat::slot_mut(&mut w.state(), a[0]) {
                slot.cooldown = 0;
            }
            result
        },
    ),
    ("heal_passes_max", "bench.magic.on_cast", |w, _, normal| {
        w.state().actors.get_mut(&HERO).unwrap().max_health += 40;
        normal.run()
    }),
    ("chicken_forever", "bench.magic.chicken", |w, a, _| {
        i64::from(w.state().actors.contains_key(&a[0]))
    }),
    // Progress.
    ("experience_twice", "bench.progress.on_experience", TWICE),
    ("skill_is_free", "bench.progress.learn", |w, _, normal| {
        let result = normal.run();
        w.state().hero.points_spent = 0;
        result
    }),
    (
        "weapon_upgrade_lost_on_load",
        "bench.save.load",
        |w, _, normal| {
            let result = normal.run();
            w.state().hero.weapon_level = 1;
            result
        },
    ),
    // People.
    (
        "person_ids_change",
        "bench.people.id",
        |w, a, normal| match normal.run() {
            0 => 0,
            id => id + w.handle(0) + a[0] % 2,
        },
    ),
    ("old_handles_still_work", "bench.people.id", |_, a, _| {
        a[0].rem_euclid(super::HANDLE_STEP)
    }),
    (
        "home_changes_overnight",
        "bench.clock.on_day",
        |w, _, normal| {
            let result = normal.run();
            for person in w
                .state()
                .actors
                .values_mut()
                .filter_map(|x| x.person.as_mut())
            {
                person.home += 1;
            }
            result
        },
    ),
    (
        "dead_people_return",
        "bench.clock.on_day",
        |w, _, normal| {
            let result = normal.run();
            for actor in w.state().actors.values_mut().filter(|x| x.person.is_some()) {
                actor.alive = true;
                actor.health = actor.max_health;
            }
            result
        },
    ),
    ("pause_ignored", "bench.people.pause", IGNORED),
    // Reputation and crime.
    ("deed_event_twice", "bench.reputation.on_deed", TWICE),
    (
        "deed_spreads",
        "bench.reputation.on_deed",
        |w, a, normal| {
            for (number, town) in &mut w.state().towns {
                town.score += if *number == a[0] { 0 } else { a[2] };
            }
            normal.run()
        },
    ),
    (
        "opinion_shared",
        "bench.reputation.on_deed",
        |w, a, normal| {
            for person in w
                .state()
                .actors
                .values_mut()
                .filter_map(|x| x.person.as_mut())
            {
                person.opinion += a[2];
            }
            normal.run()
        },
    ),
    (
        "seventh_label_kept",
        "bench.reputation.on_label",
        |w, a, normal| {
            if a[1] != 0 && a[2] != 0 {
                w.state()
                    .towns
                    .get_mut(&a[0])
                    .unwrap()
                    .labels
                    .insert(0, a[1]);
            }
            normal.run()
        },
    ),
    (
        "label_event_names_no_old_label",
        "bench.reputation.on_label",
        |_, a, normal| normal.run_with(&[a[0], 0, a[2]]),
    ),
    ("guards_called_twice", "bench.crime.on_guards", TWICE),
    (
        "no_criminal_label",
        "bench.reputation.add_label",
        |_, a, normal| {
            if a[1] == town::CRIMINAL {
                0
            } else {
                normal.run()
            }
        },
    ),
    ("fine_taken_twice", "bench.crime.pay", |w, a, normal| {
        let bounty = w.call("bench.crime.bounty", a);
        let result = normal.run();
        w.state().hero.gold -= bounty;
        result
    }),
    ("bounty_not_cleared", "bench.crime.pay", |w, a, normal| {
        let bounty = w.call("bench.crime.bounty", a);
        let result = normal.run();
        w.state().towns.get_mut(&a[0]).unwrap().bounty = bounty;
        result
    }),
    ("opinions_forgiven", "bench.crime.pay", |w, _, normal| {
        for person in w
            .state()
            .actors
            .values_mut()
            .filter_map(|x| x.person.as_mut())
        {
            person.opinion = 0;
        }
        normal.run()
    }),
    ("towns_survive_load", "bench.save.load", |w, _, normal| {
        let towns = w.state().towns.clone();
        let result = normal.run();
        w.state().towns = towns;
        result
    }),
    ("gold_survives_load", "bench.save.load", |w, _, normal| {
        let gold = w.state().hero.gold;
        let result = normal.run();
        w.state().hero.gold = gold;
        result
    }),
    // Family.
    ("relation_event_twice", "bench.family.on_relation", TWICE),
    (
        "widowed_not_reported",
        "bench.family.on_relation",
        |_, a, normal| {
            if a[2] == town::Relation::Widowed as i64 {
                normal.silently()
            } else {
                normal.run()
            }
        },
    ),
    (
        "child_record_lost_on_load",
        "bench.save.load",
        |w, _, normal| {
            let result = normal.run();
            for person in w
                .state()
                .actors
                .values_mut()
                .filter_map(|x| x.person.as_mut())
            {
                person.parent = 0;
            }
            result
        },
    ),
    (
        "one_marriage_only",
        "bench.family.on_relation",
        |w, a, normal| {
            if a[2] == town::Relation::Married as i64 {
                for (id, actor) in &mut w.state().actors {
                    if let Some(person) = actor.person.as_mut().filter(|_| *id != a[0]) {
                        person.relation = town::Relation::Stranger;
                    }
                }
            }
            normal.run()
        },
    ),
    (
        "divorced_spouse_stays",
        "bench.family.divorce",
        |w, a, normal| {
            let home = w.call("bench.people.home", a);
            let result = normal.run();
            town::move_family(&mut w.state(), a[0], home);
            result
        },
    ),
    // Property and business.
    ("home_is_free", "bench.property.on_owner", |w, _, normal| {
        w.state().hero.gold += town::HOME_PRICE;
        normal.run()
    }),
    ("owner_event_twice", "bench.property.on_owner", TWICE),
    ("rent_twice", "bench.property.on_rent", TWICE),
    ("no_rent", "bench.property.on_rent", IGNORED),
    ("eviction_ignored", "bench.property.evict", IGNORED),
    (
        "own_home_pays_rent",
        "bench.clock.on_day",
        |w, _, normal| {
            let home = w.state().hero.home;
            if home != 0 {
                w.call("bench.property.on_rent", &[home, HERO, 10]);
            }
            normal.run()
        },
    ),
    ("staff_event_twice", "bench.business.on_staff", TWICE),
    ("wage_change_ignored", "bench.business.set_wage", IGNORED),
    (
        "staff_bonus_piles_up",
        "bench.clock.on_day",
        |w, _, normal| {
            let result = normal.run();
            for business in w.state().businesses.values_mut() {
                let staff = business.staff.len() as i64;
                business.chest += staff * staff;
            }
            result
        },
    ),
    (
        "chest_stays_full",
        "bench.business.empty_chest",
        |w, a, normal| {
            let profit = normal.run();
            w.state().businesses.get_mut(&a[0]).unwrap().chest = profit;
            profit
        },
    ),
    (
        "fired_stay_on_payroll",
        "bench.business.on_staff",
        |w, a, normal| {
            if a[2] == 0 {
                let mut state = w.state();
                state
                    .businesses
                    .get_mut(&a[0])
                    .unwrap()
                    .staff
                    .insert(a[1], 10);
            }
            normal.run()
        },
    ),
    // Shops and jobs.
    ("stock_is_shared", "bench.shops.buy", |w, a, normal| {
        let result = normal.run();
        for (id, shop) in &mut w.state().shops {
            if let Some((count, _)) = shop.stock.get_mut(&a[1]).filter(|_| *id != a[0]) {
                *count -= result;
            }
        }
        result
    }),
    ("sold_item_is_kept", "bench.shops.sell", |w, a, normal| {
        let result = normal.run();
        *w.state().hero.items.entry(a[1]).or_default() += result;
        result
    }),
    ("markup_paid_twice", "bench.shops.buy", |w, _, normal| {
        let disliked = w.state().towns.values().any(|t| t.score < 0);
        if disliked {
            w.state().hero.gold -= 10;
        }
        normal.run()
    }),
    ("last_item_sold_twice", "bench.shops.buy", |w, a, normal| {
        let result = normal.run();
        if result == 0 {
            *w.state().hero.items.entry(a[1]).or_default() += 1;
        }
        1
    }),
    ("accuracy_ignored", "bench.jobs.strike", |_, _, normal| {
        normal.run_with(&[50])
    }),
    ("job_paid_twice", "bench.jobs.finish", |w, _, normal| {
        let pay = normal.run();
        w.state().hero.gold += pay;
        pay
    }),
    ("leaving_pays", "bench.jobs.leave", |w, _, normal| {
        w.state().hero.gold += 20;
        normal.run()
    }),
    ("job_day_lost_on_load", "bench.save.load", |w, _, normal| {
        let result = normal.run();
        w.state().hero.jobs_done_on.clear();
        result
    }),
    // Story, looks and the companion.
    ("stage_event_twice", "bench.story.on_stage", TWICE),
    ("stage_skipped", "bench.story.advance", TWICE),
    (
        "stages_replayed_on_load",
        "bench.save.load",
        |w, _, normal| {
            let result = normal.run();
            for stage in 1..=w.call("bench.story.stage", &[]) {
                w.call("bench.story.on_stage", &[stage]);
            }
            result
        },
    ),
    ("choice_lost_on_load", "bench.save.load", |w, _, normal| {
        let result = normal.run();
        w.state().hero.choice = 0;
        result
    }),
    ("door_opens_again", "bench.story.open_door", IGNORED),
    ("looks_lost_on_load", "bench.save.load", |w, _, normal| {
        let result = normal.run();
        w.state().actors.get_mut(&HERO).unwrap().looks = [0; 6];
        result
    }),
    (
        "looks_lost_on_journey",
        "bench.area.travel",
        |w, _, normal| {
            w.state().actors.get_mut(&HERO).unwrap().looks[4] = 0;
            normal.run()
        },
    ),
    (
        "haircut_removes_tattoo",
        "bench.looks.set",
        |w, a, normal| {
            if a[1] == 3 {
                w.state().actors.get_mut(&a[0]).unwrap().looks[3] = 0;
            }
            normal.run()
        },
    ),
    ("outfit_replaces_body", "bench.looks.set", |w, a, normal| {
        if a[1] == 6 {
            w.state().actors.get_mut(&a[0]).unwrap().looks[0] = 0;
        }
        normal.run()
    }),
    (
        "growing_up_mixes_looks",
        "bench.story.grow_up",
        |w, _, normal| {
            let result = normal.run();
            w.state()
                .actors
                .get_mut(&HERO)
                .unwrap()
                .looks
                .rotate_left(1);
            result
        },
    ),
    ("companion_event_twice", "bench.companion.on_change", TWICE),
    ("control_survives_cutscene", "bench.story.cutscene", IGNORED),
    (
        "control_survives_load",
        "bench.save.load",
        |w, _, normal| {
            let lease = w.state().hero.lease;
            let result = normal.run();
            w.state().hero.lease = lease;
            result
        },
    ),
    (
        "control_survives_death",
        "bench.companion.on_change",
        |w, a, normal| {
            w.state().hero.lease = a[1] == 0;
            normal.run()
        },
    ),
    // Where systems meet.
    (
        "chicken_loses_new_body",
        "bench.magic.cast",
        |w, a, normal| {
            let result = normal.run();
            if let Some(target) = w.state().actors.get_mut(&a[1]) {
                target.looks[0] = 0;
            }
            result
        },
    ),
    (
        "defeat_ends_god_mode",
        "bench.story.scripted_defeat",
        |w, _, normal| {
            w.state().hero.god_mode = false;
            normal.run()
        },
    ),
    (
        "payroll_keeps_the_dead",
        "bench.combat.on_death",
        |w, a, normal| {
            let businesses = w.state().businesses.clone();
            let result = normal.run();
            if w.state().actors[&a[0]].person.is_some() {
                w.state().businesses = businesses;
            }
            result
        },
    ),
    (
        "lift_stuck_after_load",
        "bench.save.load",
        |w, _, normal| {
            let result = normal.run();
            for actor in w.state().actors.values_mut().filter(|x| x.lifted_for > 0) {
                actor.lifted_for = i64::MAX;
            }
            result
        },
    ),
    (
        "region_reuses_ids",
        "bench.area.open_region",
        |w, _, normal| {
            let result = normal.run();
            let mut state = w.state();
            let known = *state.actors.keys().nth(1).unwrap();
            let (new, person) = state.actors.pop_last().unwrap();
            let old = state.actors.insert(known, person).unwrap();
            state.actors.insert(new, old);
            result
        },
    ),
];
