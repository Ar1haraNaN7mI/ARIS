//! A sample is a rated downstream turn, including any tool steps. One
//! publication contributes once regardless of its number of source roles.
use super::{median, DeliveryEffort, PartnerEfficiency, ReceiptPrices};

#[derive(Default)]
pub(super) struct Samples {
    elapsed: Vec<u64>,
    requests: Vec<u64>,
    tokens: Vec<u64>,
    estimates: Vec<u64>,
}

impl Samples {
    pub(super) fn observe(
        &mut self,
        model: &str,
        sample: DeliveryEffort,
        rates: Option<&ReceiptPrices>,
    ) {
        if sample.elapsed_ms == 0 || sample.requests == 0 {
            return;
        }
        self.elapsed.push(sample.elapsed_ms);
        self.requests.push(sample.requests);
        self.tokens.extend(sample.tokens);
        if sample.kei.len() as u64 == sample.requests {
            self.estimates
                .extend(rates.and_then(|r| r.high_microusd(model, &sample.kei)));
        }
    }

    /// Compare the same set of deliveries for every displayed metric.
    /// Missing counters must not reduce the apparent cost of a model.
    pub(super) fn finish(mut self) -> Option<PartnerEfficiency> {
        let samples = self.elapsed.len();
        let complete = |values: &mut [u64]| {
            if values.len() == samples {
                median(values)
            } else {
                None
            }
        };
        Some(PartnerEfficiency {
            samples,
            median_ms: median(&mut self.elapsed)?,
            median_requests: median(&mut self.requests)?,
            median_tokens: complete(&mut self.tokens),
            median_cost_microusd: complete(&mut self.estimates),
        })
    }
}
