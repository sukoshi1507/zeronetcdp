//! Latency statistics shared by the ICMP and TCP pings.

#[derive(Debug, Clone, PartialEq, Default)]
pub struct PingStats {
    pub sent: u32,
    pub received: u32,
    /// Replies that were a refusal (TCP reset): the host answered, the port is closed.
    pub refused: u32,
    pub min_ms: Option<f64>,
    pub avg_ms: Option<f64>,
    pub max_ms: Option<f64>,
    /// Mean absolute difference between consecutive round trips.
    pub jitter_ms: Option<f64>,
}

impl PingStats {
    pub fn from_samples(sent: u32, refused: u32, samples: &[f64]) -> Self {
        let received = samples.len() as u32;
        if samples.is_empty() {
            return PingStats {
                sent,
                refused,
                ..PingStats::default()
            };
        }
        let sum: f64 = samples.iter().sum();
        let jitter = (samples.len() > 1).then(|| {
            let total: f64 = samples.windows(2).map(|w| (w[1] - w[0]).abs()).sum();
            total / (samples.len() - 1) as f64
        });
        PingStats {
            sent,
            received,
            refused,
            min_ms: samples.iter().copied().reduce(f64::min),
            avg_ms: Some(sum / samples.len() as f64),
            max_ms: samples.iter().copied().reduce(f64::max),
            jitter_ms: jitter,
        }
    }

    pub fn loss_percent(&self) -> f64 {
        if self.sent == 0 {
            return 0.0;
        }
        f64::from(self.sent - self.received.min(self.sent)) * 100.0 / f64::from(self.sent)
    }
}
