//! Market Day, the Rust part: finds the shortest trip on its own thread, so the game never waits.
//!
//! Quick work is a function that Lua calls directly: `trip_length` in the interface `routes`.
//! Slow work comes as the event `market-day:plan_route`, and the answer goes back as
//! `market-day:route_ready`.
//!
//! Build and run it in the mock game:
//!   cargo build --manifest-path examples/market-day/Cargo.toml
//!   fablex run examples/market-day --frames 20000

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use fablex_sdk::{
    export_fablex_plugin, FablexLogLevel, FablexPlugin, FablexStatus, HostApi, KeptHost, SdkError,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const MOD_ID: &str = "market-day";
/// Each extra stop multiplies the work, so refuse a list that would take minutes.
const MAX_STOPS: usize = 10;

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Settings {
    route: RouteSettings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RouteSettings {
    return_to_start: bool,
}

/// What Lua passes to `trip_length`.
#[derive(Debug, Deserialize)]
struct TripLength {
    stops: Vec<Stop>,
}

/// What Lua sends with `plan_route`. Fields that are not listed here, such as `name`, are ignored.
#[derive(Debug, Deserialize)]
struct PlanRoute {
    request: u32,
    stops: Vec<Stop>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct Stop {
    x: f64,
    y: f64,
}

/// What Lua gets back: a route, or the reason there is none.
#[derive(Debug, Default, Serialize)]
struct RouteReady {
    request: u32,
    /// Positions in the list that Lua sent, counted from 1 as Lua does.
    order: Vec<usize>,
    metres: f64,
    error: Option<String>,
}

#[derive(Debug, Default)]
pub struct MarketDay {
    /// The event handler puts work in here. Emptying it tells the worker to stop.
    jobs: Arc<Mutex<Option<Sender<PlanRoute>>>>,
    worker: Option<JoinHandle<()>>,
}

impl FablexPlugin for MarketDay {
    fn mod_id(&self) -> &str {
        MOD_ID
    }

    fn on_register(&mut self, host: &HostApi<'_>) -> Result<(), SdkError> {
        let settings = host.config::<Settings>()?;
        let return_to_start = settings.route.return_to_start;

        // Runs while Lua and the game wait, so it must be quick.
        host.provide_interface("routes", "1.0.0", move |method, args| match method {
            "trip_length" => {
                let trip =
                    TripLength::deserialize(args).map_err(|_| FablexStatus::ErrInvalidArg)?;
                Ok(json!(trip_length(&trip.stops, return_to_start)))
            }
            _ => Err(FablexStatus::ErrNotFound),
        })?;

        let (sender, receiver) = mpsc::channel();
        *lock(&self.jobs) = Some(sender);

        let kept = Arc::new(host.keep()?);
        let worker_host = Arc::clone(&kept);
        self.worker = Some(std::thread::spawn(move || {
            work(&worker_host, &receiver, return_to_start);
        }));

        // This handler runs inside Lua's `fablex.events.emit`, while the game waits.
        // So it only reads the request and hands it over.
        let jobs = Arc::clone(&self.jobs);
        host.subscribe_event(
            "market-day:plan_route",
            move |_topic, json| match serde_json::from_str::<PlanRoute>(json) {
                Ok(job) => {
                    if let Some(sender) = &*lock(&jobs) {
                        let _ = sender.send(job);
                    }
                }
                Err(e) => kept.log(FablexLogLevel::Warn, &format!("Bad plan_route event: {e}")),
            },
        )?;
        Ok(())
    }

    /// The worker must end before FableExt unloads this library.
    fn on_unload(&mut self) -> Result<(), SdkError> {
        lock(&self.jobs).take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        Ok(())
    }
}

/// The worker thread. It may take its time, but it must not touch the game or send events.
fn work(host: &Arc<KeptHost>, jobs: &Receiver<PlanRoute>, return_to_start: bool) {
    while let Ok(job) = jobs.recv() {
        let reply = answer(&job, return_to_start);
        send_to_lua(host, reply);
    }
}

/// Goes back to the game's frame thread, the only one that may send events.
fn send_to_lua(host: &Arc<KeptHost>, reply: RouteReady) {
    let task_host = Arc::clone(host);
    let queued = host.run_on_frame_thread(move || {
        let sent = task_host
            .api()
            .and_then(|api| api.emit_event("market-day:route_ready", &reply));
        if let Err(e) = sent {
            task_host.log(
                FablexLogLevel::Warn,
                &format!("Could not send the route: {e}"),
            );
        }
    });
    if let Err(e) = queued {
        host.log(
            FablexLogLevel::Warn,
            &format!("Could not return the route: {e}"),
        );
    }
}

fn answer(job: &PlanRoute, return_to_start: bool) -> RouteReady {
    if job.stops.len() < 2 || job.stops.len() > MAX_STOPS {
        return RouteReady {
            request: job.request,
            error: Some(format!(
                "send 2 to {MAX_STOPS} stops, not {}",
                job.stops.len()
            )),
            ..RouteReady::default()
        };
    }
    let (metres, order) = shortest_trip(&job.stops, return_to_start);
    RouteReady {
        request: job.request,
        order: order.iter().map(|i| i + 1).collect(),
        metres,
        error: None,
    }
}

/// The length of the trip in the order given.
fn trip_length(stops: &[Stop], return_to_start: bool) -> f64 {
    let there: f64 = stops.windows(2).map(|w| distance(w[0], w[1])).sum();
    match (stops.first(), stops.last()) {
        (Some(&first), Some(&last)) if return_to_start => there + distance(last, first),
        _ => there,
    }
}

/// Tries every order of the stops after the first one.
fn shortest_trip(stops: &[Stop], return_to_start: bool) -> (f64, Vec<usize>) {
    let mut best = (f64::INFINITY, Vec::new());
    let mut order: Vec<usize> = (0..stops.len()).collect();
    try_orders(stops, return_to_start, &mut order, 1, 0.0, &mut best);
    best
}

fn try_orders(
    stops: &[Stop],
    return_to_start: bool,
    order: &mut [usize],
    next: usize,
    metres: f64,
    best: &mut (f64, Vec<usize>),
) {
    let here = stops[order[next - 1]];
    if next == order.len() {
        let total = metres
            + if return_to_start {
                distance(here, stops[0])
            } else {
                0.0
            };
        if total < best.0 {
            *best = (total, order.to_vec());
        }
        return;
    }
    for i in next..order.len() {
        order.swap(next, i);
        let step = distance(here, stops[order[next]]);
        try_orders(stops, return_to_start, order, next + 1, metres + step, best);
        order.swap(next, i);
    }
}

fn distance(a: Stop, b: Stop) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

export_fablex_plugin!(MarketDay);

#[cfg(test)]
mod tests {
    use super::*;

    fn line(xs: &[f64]) -> Vec<Stop> {
        xs.iter().map(|&x| Stop { x, y: 0.0 }).collect()
    }

    #[test]
    fn finds_the_shortest_trip() {
        let stops = line(&[0.0, 30.0, 10.0, 20.0]);
        assert_eq!(trip_length(&stops, false), 60.0);
        assert_eq!(trip_length(&stops, true), 80.0);
        assert_eq!(shortest_trip(&stops, false), (30.0, vec![0, 2, 3, 1]));
        assert_eq!(shortest_trip(&stops, true).0, 60.0);
    }

    #[test]
    fn refuses_a_list_that_would_take_too_long() {
        let job = PlanRoute {
            request: 7,
            stops: line(&[0.0; MAX_STOPS + 1]),
        };
        let reply = answer(&job, true);
        assert_eq!(reply.request, 7);
        assert!(reply.error.is_some());
    }
}
