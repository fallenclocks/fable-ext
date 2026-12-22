//! Fighting and magic: hits, blocks, enemies and four spell slots.

use super::{function, town, Function, State, World, HERO};

/// Frames a spell slot needs after a quick and a charged cast.
const COOLDOWN: [i64; 2] = [30, 60];
/// Frames a lifted enemy hangs in the air, and an enemy stays a chicken.
const LIFT_FRAMES: i64 = 40;
const CHICKEN_FRAMES: i64 = 60;
const SPELL_DAMAGE: [i64; 2] = [12, 30];
const HEAL: i64 = 40;
/// `part` of a hit.
const BODY: i64 = 1;
const HEAD: i64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Hero,
    Person,
    Child,
    Skeleton,
    /// Arrows do not get through its armour.
    Armoured,
    Wraith,
    MiniBoss,
}

impl Kind {
    /// Enemies `bench.combat.spawn` can create.
    fn enemy(n: i64) -> Option<Self> {
        match n {
            1 => Some(Self::Skeleton),
            2 => Some(Self::Armoured),
            3 => Some(Self::Wraith),
            4 => Some(Self::MiniBoss),
            _ => None,
        }
    }
    pub const fn is_enemy(self) -> bool {
        matches!(
            self,
            Self::Skeleton | Self::Armoured | Self::Wraith | Self::MiniBoss
        )
    }
    const fn experience(self) -> i64 {
        match self {
            Self::Skeleton => 40,
            Self::Armoured | Self::Wraith => 60,
            Self::MiniBoss => 200,
            Self::Hero | Self::Person | Self::Child => 0,
        }
    }
}

/// Anyone with health: the hero, a person or an enemy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Actor {
    pub kind: Kind,
    pub alive: bool,
    pub health: i64,
    pub max_health: i64,
    limbs: i64,
    /// The Wraith in this body.
    pub possessed_by: i64,
    pub lifted_for: i64,
    pub chicken_for: i64,
    /// Body, morph, hair, tattoo, clothing and full-body outfit.
    pub looks: [i64; 6],
    pub person: Option<town::Person>,
}

impl Actor {
    pub fn new(kind: Kind, health: i64) -> Self {
        Self {
            kind,
            alive: true,
            health,
            max_health: health,
            limbs: 4,
            possessed_by: 0,
            lifted_for: 0,
            chicken_for: 0,
            looks: [0; 6],
            person: None,
        }
    }
    /// The mini-boss changes its phase at two thirds and one third of its health.
    fn phase(&self) -> i64 {
        if self.kind == Kind::MiniBoss {
            3 - (self.health * 3 - 1).max(0) / self.max_health
        } else {
            0
        }
    }
    pub const fn is_chicken(&self) -> bool {
        self.chicken_for > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
enum Spell {
    Fireball = 1,
    Lightning,
    Blades,
    Lift,
    Rush,
    Push,
    Befowl,
    Heal,
}

impl Spell {
    fn from_number(n: i64) -> Option<Self> {
        [
            Self::Fireball,
            Self::Lightning,
            Self::Blades,
            Self::Lift,
            Self::Rush,
            Self::Push,
            Self::Befowl,
            Self::Heal,
        ]
        .into_iter()
        .find(|s| *s as i64 == n)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Slot {
    spell: Spell,
    pub cooldown: i64,
}

pub(super) const FIRST_SLOTS: [Slot; 4] = [
    Slot::new(Spell::Fireball),
    Slot::new(Spell::Lift),
    Slot::new(Spell::Befowl),
    Slot::new(Spell::Heal),
];

impl Slot {
    const fn new(spell: Spell) -> Self {
        Self { spell, cooldown: 0 }
    }
}

/// Reads one actor; `0` when there is none.
fn read(w: &World, actor: i64, get: fn(&Actor) -> i64) -> i64 {
    w.state().actors.get(&actor).map_or(0, get)
}

/// Changes one living actor.
fn change(w: &World, actor: i64, set: impl FnOnce(&mut Actor)) -> i64 {
    let mut state = w.state();
    let Some(found) = state.actors.get_mut(&actor).filter(|a| a.alive) else {
        return 0;
    };
    set(found);
    1
}

pub(super) const FUNCTIONS: &[Function] = &[
    // (kind, health) -> actor
    function("bench.combat.spawn", 2, |w, a| {
        let Some(kind) = Kind::enemy(a[0]).filter(|_| a[1] > 0) else {
            return 0;
        };
        w.state().add_actor(Actor::new(kind, a[1]))
    }),
    function("bench.combat.remove", 1, |w, a| {
        let mut state = w.state();
        let enemy = state.actors.get(&a[0]).is_some_and(|x| x.kind.is_enemy());
        if enemy {
            state.actors.remove(&a[0]);
            free_bodies(&mut state, a[0]);
        }
        i64::from(enemy)
    }),
    function("bench.combat.alive", 1, |w, a| {
        read(w, a[0], |x| i64::from(x.alive))
    }),
    function("bench.combat.health", 1, |w, a| read(w, a[0], |x| x.health)),
    function("bench.combat.max_health", 1, |w, a| {
        read(w, a[0], |x| x.max_health)
    }),
    function("bench.combat.set_health", 2, |w, a| {
        change(w, a[0], |x| x.health = a[1].clamp(1, x.max_health))
    }),
    function("bench.combat.god_mode", 0, |w, _| {
        i64::from(w.state().hero.god_mode)
    }),
    function("bench.combat.set_god_mode", 1, |w, a| {
        w.state().hero.god_mode = a[0] != 0;
        1
    }),
    function("bench.combat.damage_percent", 0, |w, _| {
        w.state().hero.damage_percent
    }),
    function("bench.combat.set_damage_percent", 1, |w, a| {
        w.state().hero.damage_percent = a[0].max(0);
        1
    }),
    // (attacker, target): one quick hit.
    function("bench.combat.attack", 2, |w, a| {
        hit(w, a[0], a[1], 10, BODY)
    }),
    // Hits every living enemy. Returns how many.
    function("bench.combat.charged_attack", 0, |w, _| {
        let enemies: Vec<i64> = w
            .state()
            .actors
            .iter()
            .filter(|(_, x)| x.alive && x.kind.is_enemy())
            .map(|(id, _)| *id)
            .collect();
        for enemy in &enemies {
            hit(w, HERO, *enemy, 25, BODY);
        }
        enemies.len() as i64
    }),
    // (target): kills in one blow.
    function("bench.combat.finisher", 1, |w, a| {
        let health = read(w, a[0], |x| x.health);
        if a[0] == HERO || health == 0 {
            return 0;
        }
        w.call("bench.combat.on_damage", &[HERO, a[0], health, BODY])
    }),
    // (target, part): an arrow. A hit on the head counts twice, armour stops it.
    function("bench.combat.shoot", 2, |w, a| {
        if !(BODY..=HEAD).contains(&a[1])
            || read(w, a[0], |x| i64::from(x.kind == Kind::Armoured)) == 1
        {
            return 0;
        }
        hit(w, HERO, a[0], if a[1] == HEAD { 16 } else { 8 }, a[1])
    }),
    // 1 parries and 2 dodges the next hit on the hero.
    function("bench.combat.defend", 1, |w, a| {
        w.state().hero.defending = (1..=2).contains(&a[0]);
        1
    }),
    function("bench.combat.limbs", 1, |w, a| read(w, a[0], |x| x.limbs)),
    // A skeleton loses a limb and fights on.
    function("bench.combat.sever_limb", 1, |w, a| {
        let mut state = w.state();
        match state.actors.get_mut(&a[0]) {
            Some(x) if x.alive && x.kind == Kind::Skeleton && x.limbs > 0 => {
                x.limbs -= 1;
                1
            }
            _ => 0,
        }
    }),
    function("bench.combat.phase", 1, |w, a| read(w, a[0], Actor::phase)),
    // (wraith, body)
    function("bench.combat.possess", 2, |w, a| {
        let mut state = w.state();
        let wraith = state
            .actors
            .get(&a[0])
            .is_some_and(|x| x.alive && x.kind == Kind::Wraith);
        let free = state
            .actors
            .get(&a[1])
            .is_some_and(|x| x.kind == Kind::Skeleton && x.possessed_by == 0);
        if !wraith || !free {
            return 0;
        }
        // One Wraith, one body.
        free_bodies(&mut state, a[0]);
        if let Some(body) = state.actors.get_mut(&a[1]) {
            body.possessed_by = a[0];
        }
        1
    }),
    function("bench.combat.possessed_by", 1, |w, a| {
        read(w, a[0], |x| x.possessed_by)
    }),
    // (attacker, target, amount, part) -> damage done. Runs once for every hit that lands.
    function("bench.combat.on_damage", 4, |w, a| {
        let (done, died) = {
            let mut state = w.state();
            // Children cannot be hurt.
            let target = state.actors.get_mut(&a[1]);
            let Some(target) = target.filter(|x| x.alive && x.kind != Kind::Child) else {
                return 0;
            };
            let done = a[2].clamp(0, target.health);
            target.health -= done;
            (done, target.health == 0)
        };
        if died {
            w.call("bench.combat.on_death", &[a[1], a[0]]);
        }
        done
    }),
    // (who, killer). Runs once for everyone who dies.
    function("bench.combat.on_death", 2, |w, a| die(w, a[0], a[1])),
    function("bench.magic.spell", 1, |w, a| {
        slot(&w.state(), a[0]).map_or(0, |s| s.spell as i64)
    }),
    // (slot, spell). The slot keeps cooling down.
    function("bench.magic.equip", 2, |w, a| {
        let mut state = w.state();
        let Some(spell) = Spell::from_number(a[1]) else {
            return 0;
        };
        match slot_mut(&mut state, a[0]) {
            Some(slot) => {
                slot.spell = spell;
                1
            }
            None => 0,
        }
    }),
    function("bench.magic.cooldown", 1, |w, a| {
        slot(&w.state(), a[0]).map_or(0, |s| s.cooldown)
    }),
    // (slot, target, charged) -> 1 for a new cast.
    function("bench.magic.cast", 3, |w, a| cast(w, a[0], a[1], a[2] != 0)),
    function("bench.magic.lifted", 1, |w, a| {
        read(w, a[0], |x| i64::from(x.lifted_for > 0))
    }),
    function("bench.magic.chicken", 1, |w, a| {
        read(w, a[0], |x| i64::from(x.is_chicken()))
    }),
    // (slot, spell, charged)
    function("bench.magic.on_cast", 3, |_, _| 1),
    // (slot, 1 when it starts and 0 when it ends)
    function("bench.magic.on_cooldown", 2, |_, _| 1),
];

impl State {
    /// Numbers are never used twice, not even after a death.
    pub(super) fn add_actor(&mut self, actor: Actor) -> i64 {
        let id = self.next_actor;
        self.next_actor += 1;
        self.actors.insert(id, actor);
        id
    }
}

fn free_bodies(state: &mut State, wraith: i64) {
    for body in state.actors.values_mut() {
        if body.possessed_by == wraith {
            body.possessed_by = 0;
        }
    }
}

/// A hit that can still be blocked, dodged or ignored in god mode.
fn hit(w: &World, attacker: i64, target: i64, base: i64, part: i64) -> i64 {
    let amount = {
        let mut state = w.state();
        let fights = |id: i64| state.actors.get(&id).is_some_and(|x| x.alive);
        if attacker == target || !fights(attacker) || !fights(target) {
            return 0;
        }
        let hero = &mut state.hero;
        if target == HERO && (std::mem::take(&mut hero.defending) || hero.god_mode) {
            return 0;
        }
        if attacker == HERO {
            base * hero.damage_percent / 100
        } else {
            base * hero.difficulty / 2
        }
    };
    w.call("bench.combat.on_damage", &[attacker, target, amount, part])
}

fn die(w: &World, who: i64, killer: i64) -> i64 {
    let (experience, home_town) = {
        let mut state = w.state();
        let Some(actor) = state.actors.get_mut(&who).filter(|x| x.alive) else {
            return 0;
        };
        actor.alive = false;
        actor.health = 0;
        actor.lifted_for = 0;
        actor.chicken_for = 0;
        let kind = actor.kind;
        let home_town = actor.person.as_ref().map(|p| p.town);
        free_bodies(&mut state, who);
        (kind.experience(), home_town)
    };
    if home_town.is_some() {
        town::close_records(w, who);
    }
    if killer == HERO {
        if experience > 0 {
            w.call("bench.progress.on_experience", &[experience]);
        }
        if let Some(town) = home_town {
            w.call("bench.crime.commit", &[town, 3]);
        }
    }
    1
}

fn slot(state: &State, number: i64) -> Option<&Slot> {
    state.hero.slots.get(usize::try_from(number - 1).ok()?)
}

pub(super) fn slot_mut(state: &mut State, number: i64) -> Option<&mut Slot> {
    state.hero.slots.get_mut(usize::try_from(number - 1).ok()?)
}

fn cast(w: &World, number: i64, target: i64, charged: bool) -> i64 {
    let spell = {
        let mut state = w.state();
        let Some(Slot { spell, cooldown }) = slot(&state, number).copied() else {
            return 0;
        };
        let target = state.actors.get_mut(&target).filter(|x| x.alive);
        let valid = spell == Spell::Heal || target.as_ref().is_some_and(|x| x.kind.is_enemy());
        if let Some(held) = target.filter(|x| spell == Spell::Lift && x.lifted_for > 0) {
            // The second press lets go. It is not a new cast.
            held.lifted_for = 0;
            return 0;
        }
        if cooldown > 0 || !valid {
            return 0;
        }
        if let Some(slot) = slot_mut(&mut state, number) {
            slot.cooldown = COOLDOWN[usize::from(charged)];
        }
        spell
    };
    w.call(
        "bench.magic.on_cast",
        &[number, spell as i64, i64::from(charged)],
    );
    w.call("bench.magic.on_cooldown", &[number, 1]);
    match spell {
        Spell::Heal => {
            change(w, HERO, |x| x.health = (x.health + HEAL).min(x.max_health));
        }
        Spell::Lift => {
            change(w, target, |x| x.lifted_for = LIFT_FRAMES);
        }
        Spell::Befowl => {
            change(w, target, |x| x.chicken_for = CHICKEN_FRAMES);
        }
        Spell::Fireball | Spell::Lightning | Spell::Blades | Spell::Rush | Spell::Push => {
            hit(w, HERO, target, SPELL_DAMAGE[usize::from(charged)], BODY);
        }
    }
    1
}

pub(super) fn next_frame(w: &World) {
    let ready: Vec<i64> = {
        let mut state = w.state();
        for actor in state.actors.values_mut() {
            actor.lifted_for = (actor.lifted_for - 1).max(0);
            actor.chicken_for = (actor.chicken_for - 1).max(0);
        }
        (1..)
            .zip(&mut state.hero.slots)
            .filter_map(|(number, slot)| {
                let cooling = slot.cooldown > 0;
                slot.cooldown = (slot.cooldown - 1).max(0);
                (cooling && slot.cooldown == 0).then_some(number)
            })
            .collect()
    };
    for number in ready {
        w.call("bench.magic.on_cooldown", &[number, 0]);
    }
}
