//! Towns and the people in them: homes, work, opinions, crime, family, shops and jobs.

use std::collections::BTreeMap;

use super::{combat, function, hero, Function, State, World, HERO};

/// Labels a town can have for the hero at once.
const MAX_LABELS: usize = 6;
pub(super) const CRIMINAL: i64 = 99;
const CRIER_PRICE: i64 = 50;
pub(super) const HOME_PRICE: i64 = 200;
const BUSINESS_PRICE: i64 = 300;
/// Days a home stands empty before someone new moves in.
const EMPTY_DAYS: i64 = 3;
/// Bounty for a theft, an assault and a murder.
const BOUNTY: [i64; 3] = [50, 100, 500];
const JOB_PAY: i64 = 20;
/// Price in a town that dislikes the hero, in percent.
const DISLIKED_PRICE: i64 = 180;

/// Where a person is. `3` is a quiet place a test can use.
const AT_HOME: i64 = 1;
const AT_WORK: i64 = 2;
const QUIET_PLACE: i64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub(super) enum Relation {
    Stranger,
    Dating,
    Engaged,
    Married,
    Divorced,
    Widowed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Person {
    pub town: i64,
    pub home: i64,
    work: i64,
    place: i64,
    paused: bool,
    pub opinion: i64,
    pub relation: Relation,
    pub parent: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Town {
    pub score: i64,
    /// Oldest first.
    pub labels: Vec<i64>,
    pub bounty: i64,
    guards_called: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Home {
    town: i64,
    owner: i64,
    rent: i64,
    empty_days: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Business {
    owner: i64,
    price: i64,
    pub chest: i64,
    /// Wage by person.
    pub staff: BTreeMap<i64, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shop {
    town: i64,
    /// `(count, base price)` by item.
    pub stock: BTreeMap<i64, (i64, i64)>,
}

/// Town `n` has homes `n1` to `n4`, business `n1` and shop `n1`. Home `n4` is empty.
pub(super) fn add_town(state: &mut State, number: i64) {
    let id = |n: i64| number * 10 + n;
    state.towns.insert(number, Town::default());
    for n in 1..=4 {
        let home = Home {
            town: number,
            owner: 0,
            rent: 10,
            empty_days: 0,
        };
        state.homes.insert(id(n), home);
    }
    let first = add_person(state, combat::Kind::Person, number, id(1));
    add_person(state, combat::Kind::Person, number, id(2));
    add_person(state, combat::Kind::Person, number, id(3));
    let child = add_person(state, combat::Kind::Child, number, id(1));
    person_mut(state, child).unwrap().parent = first;
    person_mut(state, first).unwrap().work = id(1);
    let business = Business {
        owner: 0,
        price: 10,
        chest: 0,
        staff: BTreeMap::from([(first, 20)]),
    };
    state.businesses.insert(id(1), business);
    let mut stock = BTreeMap::from([(1, (5, 20)), (2, (1, 150))]);
    if number > 2 {
        // Only the expansion sells this one.
        stock.insert(3, (2, 400));
    }
    let shop = Shop {
        town: number,
        stock,
    };
    state.shops.insert(id(1), shop);
}

fn add_person(state: &mut State, kind: combat::Kind, town: i64, home: i64) -> i64 {
    let mut actor = combat::Actor::new(kind, 50);
    actor.person = Some(Person {
        town,
        home,
        work: 0,
        place: AT_HOME,
        paused: false,
        opinion: 0,
        relation: Relation::Stranger,
        parent: 0,
    });
    state.add_actor(actor)
}

fn person_mut(state: &mut State, who: i64) -> Option<&mut Person> {
    state.actors.get_mut(&who)?.person.as_mut()
}

/// Living people, children included.
fn people(state: &State) -> impl Iterator<Item = (i64, &Person)> {
    state
        .actors
        .iter()
        .filter(|(_, x)| x.alive)
        .filter_map(|(id, x)| Some((*id, x.person.as_ref()?)))
}

fn read(w: &World, who: i64, get: fn(&Person) -> i64) -> i64 {
    let state = w.state();
    let person = state.actors.get(&who).and_then(|x| x.person.as_ref());
    person.map_or(0, get)
}

/// People the hero sees: those living in this town, in a fixed order.
fn loaded(state: &State) -> Vec<i64> {
    people(state)
        .filter(|(_, p)| p.town == state.town)
        .map(|(id, _)| id)
        .collect()
}

/// Who pays rent for a home: the first grown-up in it, unless the hero lives there too.
fn tenant(state: &State, home: i64) -> i64 {
    if home == 0 || state.hero.home == home {
        return 0;
    }
    people(state)
        .find(|(id, p)| p.home == home && state.adult(*id).is_some())
        .map_or(0, |(id, _)| id)
}

/// Moves a person and their children.
pub(super) fn move_family(state: &mut State, who: i64, home: i64) {
    let family: Vec<i64> = people(state)
        .filter(|(id, p)| *id == who || p.parent == who)
        .map(|(id, _)| id)
        .collect();
    let town = state.homes.get(&home).map(|h| h.town);
    for member in family {
        if let Some(person) = person_mut(state, member) {
            person.home = home;
            person.town = town.unwrap_or(person.town);
        }
    }
}

pub(super) const FUNCTIONS: &[Function] = &[
    function("bench.people.count", 0, |w, _| {
        loaded(&w.state()).len() as i64
    }),
    // (index from 0) -> handle, valid until the next load or journey.
    function("bench.people.at", 1, |w, a| {
        let found = usize::try_from(a[0])
            .ok()
            .and_then(|i| loaded(&w.state()).get(i).copied());
        found.map_or(0, |id| w.handle(id))
    }),
    // (handle) -> the person's own number, or 0 for an old handle.
    function("bench.people.id", 1, |w, a| w.actor_of(a[0])),
    // (id) -> handle, if they are loaded.
    function("bench.people.find", 1, |w, a| {
        let here = loaded(&w.state()).contains(&a[0]);
        if here {
            w.handle(a[0])
        } else {
            0
        }
    }),
    function("bench.people.is_child", 1, |w, a| {
        let state = w.state();
        let child = state
            .actors
            .get(&a[0])
            .is_some_and(|x| x.kind == combat::Kind::Child);
        i64::from(child)
    }),
    function("bench.people.home", 1, |w, a| read(w, a[0], |p| p.home)),
    function("bench.people.work", 1, |w, a| read(w, a[0], |p| p.work)),
    function("bench.people.place", 1, |w, a| read(w, a[0], |p| p.place)),
    // (who, place): 1 home, 2 work, 3 a quiet place.
    function("bench.people.move", 2, |w, a| {
        if !(AT_HOME..=QUIET_PLACE).contains(&a[1]) {
            return 0;
        }
        edit(w, a[0], |p| p.place = a[1])
    }),
    // (who, 1 or 0): stops or restarts the daily routine.
    function("bench.people.pause", 2, |w, a| {
        edit(w, a[0], |p| p.paused = a[1] != 0)
    }),
    function("bench.people.opinion", 1, |w, a| {
        read(w, a[0], |p| p.opinion)
    }),
    // (who, weight): something the hero did for or to one person.
    function("bench.reputation.deed", 2, |w, a| {
        let town = {
            let mut state = w.state();
            if state.actors.get(&a[0]).is_none_or(|x| !x.alive) {
                return 0;
            }
            let Some(person) = person_mut(&mut state, a[0]) else {
                return 0;
            };
            person.opinion += a[1] * 2;
            let town = person.town;
            if let Some(town) = state.towns.get_mut(&town) {
                town.score += a[1];
            }
            town
        };
        w.call("bench.reputation.on_deed", &[town, a[0], a[1]])
    }),
    // (town, person, weight)
    function("bench.reputation.on_deed", 3, |_, _| 1),
    function("bench.reputation.score", 1, |w, a| {
        w.state().towns.get(&a[0]).map_or(0, |t| t.score)
    }),
    function("bench.reputation.label_count", 1, |w, a| {
        w.state()
            .towns
            .get(&a[0])
            .map_or(0, |t| t.labels.len() as i64)
    }),
    // (town, index from 0, oldest first)
    function("bench.reputation.label", 2, |w, a| {
        let state = w.state();
        let Some(town) = state.towns.get(&a[0]) else {
            return 0;
        };
        let label = usize::try_from(a[1]).ok().and_then(|i| town.labels.get(i));
        label.copied().unwrap_or(0)
    }),
    // (town, label): a label too many replaces the oldest.
    function("bench.reputation.add_label", 2, |w, a| {
        let replaced = {
            let mut state = w.state();
            let Some(town) = state.towns.get_mut(&a[0]) else {
                return 0;
            };
            if a[1] <= 0 || town.labels.contains(&a[1]) {
                return 0;
            }
            let full = town.labels.len() == MAX_LABELS;
            let replaced = if full { town.labels.remove(0) } else { 0 };
            town.labels.push(a[1]);
            replaced
        };
        w.call("bench.reputation.on_label", &[a[0], replaced, a[1]])
    }),
    // (town, old label, new label): the Town Crier replaces one, for gold.
    function("bench.reputation.town_crier", 3, |w, a| {
        {
            let mut state = w.state();
            let state = &mut *state;
            let Some(town) = state.towns.get_mut(&a[0]) else {
                return 0;
            };
            let place = town.labels.iter().position(|l| *l == a[1]);
            let new = a[2] > 0 && !town.labels.contains(&a[2]);
            let (Some(place), true) = (place, new) else {
                return 0;
            };
            if a[1] == CRIMINAL || !state.hero.pay(CRIER_PRICE) {
                return 0;
            }
            town.labels[place] = a[2];
        }
        w.call("bench.reputation.on_label", &[a[0], a[1], a[2]])
    }),
    // (town, replaced label or 0, new label or 0)
    function("bench.reputation.on_label", 3, |_, _| 1),
    // (town, 1 theft, 2 assault or 3 murder)
    function("bench.crime.commit", 2, |w, a| {
        let Some(bounty) = usize::try_from(a[1] - 1).ok().and_then(|i| BOUNTY.get(i)) else {
            return 0;
        };
        {
            let mut state = w.state();
            let Some(town) = state.towns.get_mut(&a[0]) else {
                return 0;
            };
            town.bounty += bounty;
            town.score -= a[1] * 10;
            for actor in state.actors.values_mut().filter(|x| x.alive) {
                if let Some(person) = actor.person.as_mut().filter(|p| p.town == a[0]) {
                    person.opinion -= a[1] * 20;
                }
            }
        }
        w.call("bench.reputation.add_label", &[a[0], CRIMINAL]);
        w.call("bench.crime.on_guards", &[a[0], a[1]])
    }),
    // (town, crime): the guards come. Runs once for every crime.
    function("bench.crime.on_guards", 2, |w, a| {
        if let Some(town) = w.state().towns.get_mut(&a[0]) {
            town.guards_called += 1;
        }
        1
    }),
    function("bench.crime.guards_called", 1, |w, a| {
        w.state().towns.get(&a[0]).map_or(0, |t| t.guards_called)
    }),
    function("bench.crime.bounty", 1, |w, a| {
        w.state().towns.get(&a[0]).map_or(0, |t| t.bounty)
    }),
    // (town): clears the bounty and the label. Nobody's opinion changes.
    function("bench.crime.pay", 1, |w, a| {
        {
            let mut state = w.state();
            let state = &mut *state;
            let Some(town) = state.towns.get_mut(&a[0]) else {
                return 0;
            };
            if town.bounty == 0 || !state.hero.pay(town.bounty) {
                return 0;
            }
            town.bounty = 0;
            town.labels.retain(|l| *l != CRIMINAL);
        }
        w.call("bench.reputation.on_label", &[a[0], CRIMINAL, 0])
    }),
    // 0 stranger, 1 dating, 2 engaged, 3 married, 4 divorced, 5 widowed.
    function("bench.family.relation", 1, |w, a| {
        read(w, a[0], |p| p.relation as i64)
    }),
    // (who): the next step from stranger to married. Grown-ups only.
    function("bench.family.next_step", 1, |w, a| {
        let next = match relation_of_adult(w, a[0]) {
            Some(Relation::Stranger | Relation::Divorced) => Relation::Dating,
            Some(Relation::Dating) => Relation::Engaged,
            Some(Relation::Engaged) => Relation::Married,
            _ => return 0,
        };
        set_relation(w, a[0], next);
        if next == Relation::Married {
            let mut state = w.state();
            let home = state.hero.home;
            if home != 0 {
                move_family(&mut state, a[0], home);
            }
        }
        1
    }),
    // Ends a marriage. The spouse and their children move out.
    function("bench.family.divorce", 1, |w, a| {
        if relation_of_adult(w, a[0]) != Some(Relation::Married) {
            return 0;
        }
        set_relation(w, a[0], Relation::Divorced);
        move_family(&mut w.state(), a[0], 0);
        1
    }),
    // (spouse) -> the new child.
    function("bench.family.add_child", 1, |w, a| {
        if relation_of_adult(w, a[0]) != Some(Relation::Married) {
            return 0;
        }
        let mut state = w.state();
        let (town, home) = person_mut(&mut state, a[0]).map_or((0, 0), |p| (p.town, p.home));
        let child = add_person(&mut state, combat::Kind::Child, town, home);
        person_mut(&mut state, child).unwrap().parent = a[0];
        child
    }),
    function("bench.family.parent", 1, |w, a| read(w, a[0], |p| p.parent)),
    // (town) -> spouses of the hero who live there.
    function("bench.family.spouses", 1, |w, a| {
        let state = w.state();
        people(&state)
            .filter(|(_, p)| p.town == a[0] && p.relation == Relation::Married)
            .count() as i64
    }),
    // (who, old, new)
    function("bench.family.on_relation", 3, |_, _| 1),
    function("bench.property.owner", 1, |w, a| {
        w.state().homes.get(&a[0]).map_or(0, |h| h.owner)
    }),
    function("bench.property.tenant", 1, |w, a| tenant(&w.state(), a[0])),
    function("bench.property.rent", 1, |w, a| {
        w.state().homes.get(&a[0]).map_or(0, |h| h.rent)
    }),
    function("bench.property.set_rent", 2, |w, a| {
        match w.state().homes.get_mut(&a[0]) {
            Some(home) if home.owner == HERO && a[1] >= 0 => {
                home.rent = a[1];
                1
            }
            _ => 0,
        }
    }),
    function("bench.property.buy", 1, |w, a| {
        {
            let mut state = w.state();
            let state = &mut *state;
            let Some(home) = state.homes.get_mut(&a[0]) else {
                return 0;
            };
            if home.owner == HERO || !state.hero.pay(HOME_PRICE) {
                return 0;
            }
            home.owner = HERO;
        }
        w.call("bench.property.on_owner", &[a[0], 0, HERO])
    }),
    // (home, old owner, new owner)
    function("bench.property.on_owner", 3, |_, _| 1),
    function("bench.property.evict", 1, |w, a| end_tenancy(w, a[0], 0)),
    // (home, gold): pays the tenant to leave.
    function("bench.property.pay_to_leave", 2, |w, a| {
        if a[1] > 0 {
            end_tenancy(w, a[0], a[1])
        } else {
            0
        }
    }),
    // (home): the hero moves in, and so does every spouse.
    function("bench.property.live_in", 1, |w, a| {
        let mut state = w.state();
        let own = state.homes.get(&a[0]).is_some_and(|h| h.owner == HERO);
        if !own || tenant(&state, a[0]) != 0 {
            return 0;
        }
        state.hero.home = a[0];
        let spouses: Vec<i64> = people(&state)
            .filter(|(_, p)| p.relation == Relation::Married)
            .map(|(id, _)| id)
            .collect();
        for spouse in spouses {
            move_family(&mut state, spouse, a[0]);
        }
        1
    }),
    function("bench.property.hero_home", 0, |w, _| w.state().hero.home),
    // (home, tenant, gold): runs once a day for every rented home of the hero.
    function("bench.property.on_rent", 3, |w, a| {
        w.state().hero.gold += a[2].max(0);
        1
    }),
    function("bench.business.owner", 1, |w, a| {
        w.state().businesses.get(&a[0]).map_or(0, |b| b.owner)
    }),
    function("bench.business.buy", 1, |w, a| {
        let mut state = w.state();
        let state = &mut *state;
        match state.businesses.get_mut(&a[0]) {
            Some(b) if b.owner != HERO && state.hero.pay(BUSINESS_PRICE) => {
                b.owner = HERO;
                1
            }
            _ => 0,
        }
    }),
    function("bench.business.staff", 1, |w, a| {
        w.state()
            .businesses
            .get(&a[0])
            .map_or(0, |b| b.staff.len() as i64)
    }),
    // (business, who) -> wage, 0 when they do not work there.
    function("bench.business.wage", 2, |w, a| {
        let state = w.state();
        let wage = state.businesses.get(&a[0]).and_then(|b| b.staff.get(&a[1]));
        wage.copied().unwrap_or(0)
    }),
    function("bench.business.set_wage", 3, |w, a| {
        let mut state = w.state();
        let business = state.businesses.get_mut(&a[0]);
        match business.filter(|b| b.owner == HERO && a[2] > 0) {
            Some(b) => b.staff.get_mut(&a[1]).map_or(0, |wage| {
                *wage = a[2];
                1
            }),
            None => 0,
        }
    }),
    function("bench.business.price", 1, |w, a| {
        w.state().businesses.get(&a[0]).map_or(0, |b| b.price)
    }),
    function("bench.business.set_price", 2, |w, a| {
        match w.state().businesses.get_mut(&a[0]) {
            Some(b) if b.owner == HERO && a[1] >= 0 => {
                b.price = a[1];
                1
            }
            _ => 0,
        }
    }),
    // (business, who, wage)
    function("bench.business.hire", 3, |w, a| {
        {
            let mut state = w.state();
            let free = state.adult(a[1]).is_some_and(|p| p.work == 0);
            let business = state.businesses.get_mut(&a[0]);
            let Some(business) = business.filter(|b| b.owner == HERO && free && a[2] > 0) else {
                return 0;
            };
            business.staff.insert(a[1], a[2]);
            if let Some(person) = person_mut(&mut state, a[1]) {
                person.work = a[0];
            }
        }
        w.call("bench.business.on_staff", &[a[0], a[1], 1])
    }),
    function("bench.business.fire", 2, |w, a| {
        {
            let mut state = w.state();
            let business = state.businesses.get_mut(&a[0]);
            let worked = business
                .filter(|b| b.owner == HERO)
                .and_then(|b| b.staff.remove(&a[1]));
            if worked.is_none() {
                return 0;
            }
            if let Some(person) = person_mut(&mut state, a[1]) {
                person.work = 0;
            }
        }
        w.call("bench.business.on_staff", &[a[0], a[1], 0])
    }),
    // (business, who, 1 hired or 0 gone)
    function("bench.business.on_staff", 3, |_, _| 1),
    function("bench.business.chest", 1, |w, a| {
        w.state().businesses.get(&a[0]).map_or(0, |b| b.chest)
    }),
    // Takes the profit out. Returns how much.
    function("bench.business.empty_chest", 1, |w, a| {
        let mut state = w.state();
        let business = state.businesses.get_mut(&a[0]);
        let Some(business) = business.filter(|b| b.owner == HERO && b.chest > 0) else {
            return 0;
        };
        let profit = std::mem::take(&mut business.chest);
        state.hero.gold += profit;
        profit
    }),
    // (shop, item)
    function("bench.shops.stock", 2, |w, a| {
        let state = w.state();
        let item = state.shops.get(&a[0]).and_then(|s| s.stock.get(&a[1]));
        item.map_or(0, |(count, _)| *count)
    }),
    // (shop, item) -> price now. Mods hook this one to change prices.
    function("bench.shops.price", 2, |w, a| {
        let state = w.state();
        let Some(shop) = state.shops.get(&a[0]) else {
            return 0;
        };
        let base = shop.stock.get(&a[1]).map_or(0, |(_, base)| *base);
        let disliked = state.towns.get(&shop.town).is_some_and(|t| t.score < 0);
        base * if disliked { DISLIKED_PRICE } else { 100 } / 100
    }),
    function("bench.shops.buy", 2, |w, a| {
        let price = w.call("bench.shops.price", a);
        let mut state = w.state();
        let state = &mut *state;
        let item = state
            .shops
            .get_mut(&a[0])
            .and_then(|s| s.stock.get_mut(&a[1]));
        match item {
            Some((count, _)) if *count > 0 && state.hero.pay(price) => {
                *count -= 1;
                *state.hero.items.entry(a[1]).or_default() += 1;
                1
            }
            _ => 0,
        }
    }),
    // (shop, item): sells one for half its price.
    function("bench.shops.sell", 2, |w, a| {
        let price = w.call("bench.shops.price", a) / 2;
        let mut state = w.state();
        let state = &mut *state;
        let owned = state.hero.items.get_mut(&a[1]).filter(|n| **n > 0);
        let item = state
            .shops
            .get_mut(&a[0])
            .and_then(|s| s.stock.get_mut(&a[1]));
        let (Some(owned), Some((count, _))) = (owned, item) else {
            return 0;
        };
        *owned -= 1;
        *count += 1;
        state.hero.gold += price;
        1
    }),
    // (job): one job at a time, each once a day.
    function("bench.jobs.start", 1, |w, a| {
        let mut state = w.state();
        let today = state.hours / 24;
        let hero = &mut state.hero;
        if a[0] <= 0 || hero.job.is_some() || hero.jobs_done_on.get(&a[0]) == Some(&today) {
            return 0;
        }
        hero.job = Some((a[0], 0, 0));
        1
    }),
    function("bench.jobs.current", 0, |w, _| {
        w.state().hero.job.map_or(0, |(job, _, _)| job)
    }),
    // (accuracy from 0 to 100)
    function("bench.jobs.strike", 1, |w, a| {
        match &mut w.state().hero.job {
            Some((_, strikes, accuracy)) => {
                *strikes += 1;
                *accuracy += a[0].clamp(0, 100);
                1
            }
            None => 0,
        }
    }),
    // Returns the pay: up to twice the base for perfect strikes, nothing without a strike.
    function("bench.jobs.finish", 0, |w, _| {
        let mut state = w.state();
        let today = state.hours / 24;
        let hero = &mut state.hero;
        let Some((job, strikes, accuracy)) = hero.job.take() else {
            return 0;
        };
        if strikes == 0 {
            return 0;
        }
        hero.jobs_done_on.insert(job, today);
        let pay = JOB_PAY + JOB_PAY * (accuracy / strikes) / 100;
        hero.gold += pay;
        pay
    }),
    // Walks away without pay.
    function("bench.jobs.leave", 0, |w, _| {
        i64::from(w.state().hero.job.take().is_some())
    }),
    function("bench.jobs.done_today", 1, |w, a| {
        let state = w.state();
        let today = state.hours / 24;
        i64::from(state.hero.jobs_done_on.get(&a[0]) == Some(&today))
    }),
];

fn edit(w: &World, who: i64, set: impl FnOnce(&mut Person)) -> i64 {
    let mut state = w.state();
    if state.actors.get(&who).is_none_or(|x| !x.alive) {
        return 0;
    }
    person_mut(&mut state, who).map_or(0, |person| {
        set(person);
        1
    })
}

fn relation_of_adult(w: &World, who: i64) -> Option<Relation> {
    w.state().adult(who).map(|p| p.relation)
}

fn set_relation(w: &World, who: i64, new: Relation) {
    let old = {
        let mut state = w.state();
        let Some(person) = person_mut(&mut state, who) else {
            return;
        };
        std::mem::replace(&mut person.relation, new)
    };
    w.call("bench.family.on_relation", &[who, old as i64, new as i64]);
}

fn end_tenancy(w: &World, home: i64, gold: i64) -> i64 {
    let mut state = w.state();
    let own = state.homes.get(&home).is_some_and(|h| h.owner == HERO);
    let who = tenant(&state, home);
    if !own || who == 0 || !state.hero.pay(gold) {
        return 0;
    }
    move_family(&mut state, who, 0);
    1
}

/// Closes what a dead person leaves behind: home, job, family and companionship.
pub(super) fn close_records(w: &World, who: i64) {
    let (relation, jobs, companion) = {
        let mut state = w.state();
        // Their children go to relatives out of town.
        for actor in state.actors.values_mut() {
            if let Some(child) = actor.person.as_mut().filter(|p| p.parent == who) {
                child.parent = 0;
                child.home = 0;
            }
        }
        let Some(person) = person_mut(&mut state, who) else {
            return;
        };
        person.home = 0;
        person.work = 0;
        person.parent = 0;
        let relation = person.relation;
        let mut jobs = Vec::new();
        for (id, business) in &mut state.businesses {
            if business.staff.remove(&who).is_some() {
                jobs.push(*id);
            }
        }
        (relation, jobs, state.hero.companion == who)
    };
    for business in jobs {
        w.call("bench.business.on_staff", &[business, who, 0]);
    }
    if relation == Relation::Married {
        set_relation(w, who, Relation::Widowed);
    }
    if companion {
        hero::companion_leaves(w);
    }
}

pub(super) fn follow_routines(state: &mut State) {
    let hour = state.hours % 24;
    for person in state.actors.values_mut().filter_map(|x| x.person.as_mut()) {
        if !person.paused {
            let working = person.work != 0 && (8..18).contains(&hour);
            person.place = if working { AT_WORK } else { AT_HOME };
        }
    }
}

/// Rent, profit and new neighbours. Runs once at every midnight.
pub(super) fn new_day(w: &World, _day: i64) -> i64 {
    let rents: Vec<[i64; 3]> = {
        let state = w.state();
        let rented = state.homes.iter().filter(|(_, h)| h.owner == HERO);
        rented
            .map(|(id, home)| [*id, tenant(&state, *id), home.rent])
            .filter(|[_, tenant, _]| *tenant != 0)
            .collect()
    };
    for rent in rents {
        w.call("bench.property.on_rent", &rent);
    }
    let mut state = w.state();
    for business in state.businesses.values_mut().filter(|b| b.owner == HERO) {
        let staff = business.staff.len() as i64;
        if staff > 0 {
            let wages: i64 = business.staff.values().sum();
            business.chest += business.price * (10 + 2 * staff) - wages;
        }
    }
    let lived_in: Vec<i64> = people(&state).map(|(_, p)| p.home).collect();
    let mut moving_in = Vec::new();
    let hero_home = state.hero.home;
    for (id, home) in &mut state.homes {
        if lived_in.contains(id) || *id == hero_home {
            home.empty_days = 0;
            continue;
        }
        home.empty_days += 1;
        if home.empty_days >= EMPTY_DAYS {
            home.empty_days = 0;
            moving_in.push((home.town, *id));
        }
    }
    for (town, home) in moving_in {
        add_person(&mut state, combat::Kind::Person, town, home);
    }
    1
}
