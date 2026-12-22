//! The hero: gold, experience, looks, the companion and the story.

use super::{combat, function, Function, State, World, HERO};

/// Experience one skill point costs.
const POINT: i64 = 100;
const LAST_STAGE: i64 = 5;
/// Number of looks a full-body outfit has.
const OUTFIT: i64 = 6;
const BODY: i64 = 1;
/// Looks of the child that do not fit the adult: body and morph.
const LOST_WHEN_GROWN: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hero {
    pub gold: i64,
    pub god_mode: bool,
    pub damage_percent: i64,
    /// 1 easy, 2 normal, 3 hard.
    pub difficulty: i64,
    pub defending: bool,
    pub slots: [combat::Slot; 4],
    experience: i64,
    pub points_spent: i64,
    skills: Vec<i64>,
    pub weapon_level: i64,
    adult: bool,
    /// The home the hero lives in.
    pub home: i64,
    pub items: std::collections::BTreeMap<i64, i64>,
    /// `(job, strikes, sum of their accuracy)`.
    pub job: Option<(i64, i64, i64)>,
    pub jobs_done_on: std::collections::BTreeMap<i64, i64>,
    pub companion: i64,
    /// A mod controls the companion.
    pub lease: bool,
    stage: i64,
    pub choice: i64,
    door_open: bool,
}

impl Default for Hero {
    fn default() -> Self {
        Self {
            gold: 1000,
            god_mode: false,
            damage_percent: 100,
            difficulty: 2,
            defending: false,
            slots: combat::FIRST_SLOTS,
            experience: 0,
            points_spent: 0,
            skills: Vec::new(),
            weapon_level: 1,
            adult: false,
            home: 0,
            items: Default::default(),
            job: None,
            jobs_done_on: Default::default(),
            companion: 0,
            lease: false,
            stage: 0,
            choice: 0,
            door_open: false,
        }
    }
}

impl Hero {
    const fn points(&self) -> i64 {
        self.experience / POINT - self.points_spent
    }
    /// Takes `price` if the hero has it.
    pub fn pay(&mut self, price: i64) -> bool {
        let enough = price >= 0 && self.gold >= price;
        if enough {
            self.gold -= price;
        }
        enough
    }
}

fn look(number: i64) -> Option<usize> {
    (BODY..=OUTFIT)
        .contains(&number)
        .then(|| (number - 1) as usize)
}

pub(super) const FUNCTIONS: &[Function] = &[
    function("bench.hero.handle", 0, |w, _| w.handle(HERO)),
    function("bench.hero.gold", 0, |w, _| w.state().hero.gold),
    function("bench.hero.add_gold", 1, |w, a| {
        let mut state = w.state();
        state.hero.gold = (state.hero.gold + a[0]).max(0);
        1
    }),
    function("bench.hero.item_count", 1, |w, a| {
        w.state().hero.items.get(&a[0]).copied().unwrap_or(0)
    }),
    function("bench.progress.experience", 0, |w, _| {
        w.state().hero.experience
    }),
    function("bench.progress.on_experience", 1, |w, a| {
        w.state().hero.experience += a[0].max(0);
        1
    }),
    function("bench.progress.points", 0, |w, _| w.state().hero.points()),
    // (skill): spends one point.
    function("bench.progress.learn", 1, |w, a| {
        let hero = &mut w.state().hero;
        if hero.points() < 1 || hero.skills.contains(&a[0]) {
            return 0;
        }
        hero.points_spent += 1;
        hero.skills.push(a[0]);
        1
    }),
    function("bench.progress.has_skill", 1, |w, a| {
        i64::from(w.state().hero.skills.contains(&a[0]))
    }),
    function("bench.progress.weapon_level", 0, |w, _| {
        w.state().hero.weapon_level
    }),
    function("bench.progress.upgrade_weapon", 0, |w, _| {
        let hero = &mut w.state().hero;
        if !hero.pay(hero.weapon_level * 100) {
            return 0;
        }
        hero.weapon_level += 1;
        1
    }),
    function("bench.progress.difficulty", 0, |w, _| {
        w.state().hero.difficulty
    }),
    function("bench.progress.set_difficulty", 1, |w, a| {
        let known = (1..=3).contains(&a[0]);
        if known {
            w.state().hero.difficulty = a[0];
        }
        i64::from(known)
    }),
    // (actor, look): 1 body, 2 morph, 3 hair, 4 tattoo, 5 clothing, 6 full-body outfit.
    function("bench.looks.get", 2, |w, a| {
        let Some(look) = look(a[1]) else { return 0 };
        w.state().actors.get(&a[0]).map_or(0, |x| x.looks[look])
    }),
    function("bench.looks.set", 3, |w, a| {
        let mut state = w.state();
        match (look(a[1]), state.actors.get_mut(&a[0])) {
            (Some(look), Some(actor)) => {
                actor.looks[look] = a[2];
                1
            }
            _ => 0,
        }
    }),
    // The body on screen: none of the actor's own while it is a chicken or in an outfit.
    function("bench.looks.visible_body", 1, |w, a| {
        let state = w.state();
        let Some(actor) = state.actors.get(&a[0]) else {
            return 0;
        };
        let covered = actor.is_chicken() || actor.looks[(OUTFIT - 1) as usize] != 0;
        if covered {
            0
        } else {
            actor.looks[(BODY - 1) as usize]
        }
    }),
    function("bench.companion.current", 0, |w, _| {
        w.state().hero.companion
    }),
    function("bench.companion.join", 1, |w, a| {
        {
            let mut state = w.state();
            let adult = state.adult(a[0]).is_some();
            if !adult || state.hero.companion != 0 {
                return 0;
            }
            state.hero.companion = a[0];
        }
        w.call("bench.companion.on_change", &[a[0], 1])
    }),
    function("bench.companion.leave", 0, |w, _| companion_leaves(w)),
    // (who, 1 joined or 0 left)
    function("bench.companion.on_change", 2, |_, _| 1),
    // A mod takes control of the companion.
    function("bench.companion.lease", 0, |w, _| {
        let hero = &mut w.state().hero;
        if hero.companion == 0 || hero.lease {
            return 0;
        }
        hero.lease = true;
        1
    }),
    function("bench.companion.leased", 0, |w, _| {
        i64::from(w.state().hero.lease)
    }),
    function("bench.story.adult", 0, |w, _| {
        i64::from(w.state().hero.adult)
    }),
    // The jump from childhood to adult life. It happens once.
    function("bench.story.grow_up", 0, |w, _| {
        {
            let mut state = w.state();
            if state.hero.adult {
                return 0;
            }
            state.hero.adult = true;
            if let Some(hero) = state.actors.get_mut(&HERO) {
                hero.looks[..LOST_WHEN_GROWN].fill(0);
            }
        }
        w.replace_loaded_actors();
        1
    }),
    function("bench.story.stage", 0, |w, _| w.state().hero.stage),
    function("bench.story.advance", 0, |w, _| {
        let stage = {
            let hero = &mut w.state().hero;
            if hero.stage == LAST_STAGE {
                return 0;
            }
            hero.stage += 1;
            hero.stage
        };
        w.call("bench.story.on_stage", &[stage])
    }),
    function("bench.story.on_stage", 1, |_, _| 1),
    function("bench.story.choice", 0, |w, _| w.state().hero.choice),
    // A permanent choice, made in a conversation.
    function("bench.story.choose", 1, |w, a| {
        {
            let hero = &mut w.state().hero;
            if hero.choice != 0 || a[0] == 0 {
                return 0;
            }
            hero.choice = a[0];
        }
        w.call("bench.story.on_choice", &[a[0]])
    }),
    function("bench.story.on_choice", 1, |_, _| 1),
    function("bench.story.open_door", 0, |w, _| {
        i64::from(!std::mem::replace(&mut w.state().hero.door_open, true))
    }),
    function("bench.story.door_open", 0, |w, _| {
        i64::from(w.state().hero.door_open)
    }),
    // A cutscene takes the companion back from the mod that controls it.
    function("bench.story.cutscene", 0, |w, _| {
        w.state().hero.lease = false;
        1
    }),
    // The story defeats the hero, god mode or not, and goes on.
    function("bench.story.scripted_defeat", 0, |w, _| {
        let mut state = w.state();
        if let Some(hero) = state.actors.get_mut(&HERO) {
            hero.health = 1;
        }
        1
    }),
];

pub(super) fn companion_leaves(w: &World) -> i64 {
    let who = {
        let hero = &mut w.state().hero;
        hero.lease = false;
        std::mem::take(&mut hero.companion)
    };
    if who == 0 {
        return 0;
    }
    w.call("bench.companion.on_change", &[who, 0])
}

impl State {
    /// A living grown-up person.
    pub(super) fn adult(&self, who: i64) -> Option<&super::town::Person> {
        let actor = self.actors.get(&who)?;
        (actor.alive && actor.kind == combat::Kind::Person)
            .then_some(actor.person.as_ref())
            .flatten()
    }
}
