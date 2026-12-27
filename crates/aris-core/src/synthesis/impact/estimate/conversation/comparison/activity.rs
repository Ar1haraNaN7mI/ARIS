//! Expose the work and the transport as two views of the same attempts.
//! A cooldown skip has no cost. A fallback may be the *first* actual request.
use super::{followup, gateway, history, Catalog, Observed, Quote, Summary};
use aris_llm::{AttemptRoute, AttemptStatus};
use serde::Serialize;

#[derive(Debug, Default, Serialize)]
pub struct Activity {
    pub previous: Option<Summary>,
    pub previous_models: Vec<String>,
    pub turns: Vec<Turn>,
    pub routes: Vec<Route>,
    pub extra: Cost,
}

#[derive(Debug, Serialize)]
pub struct Turn {
    pub id: String,
    pub kind: &'static str,
    pub links: Vec<Link>,
    pub actual: Summary,
}

#[derive(Debug, Serialize)]
pub struct Link {
    pub tunnel_id: String,
    pub message_id: String,
}

#[derive(Debug, Serialize)]
pub struct Route {
    pub model: Option<String>,
    pub route: AttemptRoute,
    pub extra_attempts: usize,
    pub failed: usize,
    pub timeouts: usize,
    pub truncated: usize,
    pub cancelled: usize,
    pub skipped: usize,
    #[serde(flatten)]
    pub cost: Cost,
}

#[derive(Debug, Default, Serialize)]
pub struct Cost {
    pub attempts: usize,
    pub priced_attempts: usize,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub matched_attempts: usize,
    pub billed_usd: Option<f64>,
}

// IDs stay in this transient counter. Resolve a whole group once in integer
// quota units, exactly like the existing worker and conversation totals.
#[derive(Default)]
struct Counter {
    attempts: usize,
    quote: Quote,
    ids: Vec<String>,
}

impl Counter {
    fn add(
        &mut self,
        turn: &history::Evidence,
        request: &history::Request,
        catalog: Option<&Catalog>,
        billing: bool,
    ) {
        self.attempts += 1;
        if let (Some(prices), Some(usage)) = (
            catalog,
            request.metered_index.and_then(|i| turn.attempts.get(i)),
        ) {
            self.quote.observe(prices, std::slice::from_ref(usage));
        }
        if billing {
            if let Some(id) = request.id_index.and_then(|i| turn.usage.request_ids.get(i)) {
                self.ids.push(id.clone());
            }
        }
    }

    fn finish(self, incomplete: bool, rates: &gateway::Rates) -> Cost {
        let priced = !incomplete
            && self.attempts > 0
            && self.quote.count == self.attempts
            && self.quote.high.is_finite();
        let (_, matched, charge) = rates.reconcile(&self.ids, self.attempts);
        Cost {
            attempts: self.attempts,
            priced_attempts: self.quote.count,
            low_usd: priced.then_some(self.quote.low),
            high_usd: priced.then_some(self.quote.high),
            matched_attempts: matched,
            billed_usd: charge.filter(|_| !incomplete),
        }
    }
}

struct Bucket {
    route: Route,
    counter: Counter,
}

impl Bucket {
    fn new(item: &history::Request) -> Self {
        Self {
            route: Route {
                route: item.route,
                model: item.model.clone(),
                extra_attempts: 0,
                failed: 0,
                timeouts: 0,
                truncated: 0,
                cancelled: 0,
                skipped: 0,
                cost: Cost::default(),
            },
            counter: Counter::default(),
        }
    }
}

fn action(kind: &str) -> &'static str {
    match kind {
        "work" => "work",
        "consult" => "consult",
        "cowork" => "cowork",
        "final_review" => "final_review",
        "peer" => "peer",
        "resume" => "resume",
        _ => "unknown",
    }
}

pub(super) struct Trace<'a> {
    catalog: Option<&'a Catalog>,
    billing: bool,
    rates: &'a gateway::Rates,
    activity: Activity,
    routes: Vec<Bucket>,
    extra: Counter,
}

impl<'a> Trace<'a> {
    pub(super) fn new(
        catalog: Option<&'a Catalog>,
        billing: bool,
        rates: &'a gateway::Rates,
    ) -> Self {
        Self {
            catalog,
            billing,
            rates,
            activity: Activity::default(),
            routes: vec![],
            extra: Counter::default(),
        }
    }

    fn actual(&self, data: Option<&history::Evidence>) -> Summary {
        let mut group = Observed::default();
        if let Some(data) = data {
            group.observe(data, self.catalog, self.billing);
        } else {
            group.totals.incomplete = true;
        }
        group.finish(self.billing, self.rates)
    }

    pub(super) fn previous(&mut self, data: Option<&history::Evidence>) {
        let Some(turn) = data.filter(|d| d.stage == Some("worker") && d.usage.attempts > 0) else {
            return;
        };
        for model in turn.requests.iter().filter_map(|r| r.model.as_ref()) {
            if !self.activity.previous_models.contains(model) {
                self.activity.previous_models.push(model.clone());
            }
        }
        self.activity.previous = Some(self.actual(Some(turn)));
    }

    pub(super) fn admin(&mut self, id: String, data: Option<&history::Evidence>) {
        self.push(id, "admin", vec![], data);
    }

    pub(super) fn worker(
        &mut self,
        id: String,
        step: Option<&followup::Action>,
        data: Option<&history::Evidence>,
    ) {
        let kind = step.map_or("unknown", |s| action(&s.kind));
        let mut links = vec![];
        if matches!(kind, "consult" | "cowork" | "peer") {
            if let Some(step) = step {
                for link in &step.links {
                    links.push(Link {
                        tunnel_id: link.tunnel_id.clone(),
                        message_id: link.message_id.clone(),
                    });
                }
            }
        }
        self.push(id, kind, links, data);
    }

    fn push(
        &mut self,
        id: String,
        kind: &'static str,
        links: Vec<Link>,
        data: Option<&history::Evidence>,
    ) {
        let actual = self.actual(data);
        self.activity.turns.push(Turn {
            id,
            kind,
            links,
            actual,
        });
        let Some(turn) = data else { return };
        for item in &turn.requests {
            let index = self
                .routes
                .iter()
                .position(|r| r.route.model == item.model && r.route.route == item.route)
                .unwrap_or_else(|| {
                    self.routes.push(Bucket::new(item));
                    self.routes.len() - 1
                });
            let bucket = &mut self.routes[index];
            let route = &mut bucket.route;
            route.skipped += item.skipped;
            match item.status {
                AttemptStatus::Success => (),
                AttemptStatus::Failed => route.failed += 1,
                AttemptStatus::Truncated => route.truncated += 1,
                AttemptStatus::Cancelled => route.cancelled += 1,
                AttemptStatus::Timeout => route.timeouts += 1,
            }
            bucket.counter.add(turn, item, self.catalog, self.billing);
            if item.attempt > 1 {
                route.extra_attempts += 1;
                self.extra.add(turn, item, self.catalog, self.billing);
            }
        }
    }

    pub(super) fn finish(mut self, incomplete: bool) -> Activity {
        for mut bucket in self.routes {
            bucket.route.cost = bucket.counter.finish(incomplete, self.rates);
            self.activity.routes.push(bucket.route);
        }
        self.activity.extra = self.extra.finish(incomplete, self.rates);
        self.activity
    }
}
