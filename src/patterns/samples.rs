//! Built-in example candle series, one per supported pattern, so the
//! pattern scanner can be tried without a data file. They are drawn from
//! straight-line price paths, which also makes them handy in tests.
//!
//! These are illustrations of each shape, not real market data.

use super::candle::Candle;

/// A named example series.
pub struct Sample {
    /// URL-safe identifier.
    pub slug: &'static str,
    pub name: &'static str,
    /// Price waypoints joined by straight lines.
    waypoints: &'static [f64],
    /// Candles between consecutive waypoints.
    candles_per_leg: usize,
}

impl Sample {
    pub fn candles(&self) -> Vec<Candle> {
        candles_from_path(self.waypoints, self.candles_per_leg)
    }

    /// Display labels for each candle: hourly times from 2026-01-01.
    pub fn times(&self) -> Vec<String> {
        (0..self.candles().len()).map(sample_time).collect()
    }
}

/// `2026-01-01 00:00`, one hour per candle. Samples stay well under the
/// 744 hours of January.
fn sample_time(i: usize) -> String {
    format!("2026-01-{:02} {:02}:00", 1 + i / 24, i % 24)
}

pub const SAMPLES: &[Sample] = &[
    Sample {
        slug: "double-top",
        name: "Double top",
        waypoints: &[95.0, 88.0, 120.0, 105.0, 119.5, 98.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "double-bottom",
        name: "Double bottom",
        waypoints: &[105.0, 112.0, 80.0, 95.0, 80.5, 102.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "head-and-shoulders",
        name: "Head and shoulders",
        waypoints: &[90.0, 84.0, 112.0, 100.0, 124.0, 101.0, 113.0, 92.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "inverse-head-and-shoulders",
        name: "Inverse head and shoulders",
        waypoints: &[110.0, 116.0, 88.0, 100.0, 76.0, 99.0, 87.0, 108.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "ascending-triangle",
        name: "Ascending triangle",
        waypoints: &[100.0, 90.0, 120.0, 100.0, 120.2, 106.0, 119.8, 111.0, 126.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "descending-triangle",
        name: "Descending triangle",
        waypoints: &[100.0, 110.0, 80.0, 100.0, 80.2, 94.0, 79.8, 89.0, 74.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "symmetrical-triangle",
        name: "Symmetrical triangle",
        waypoints: &[100.0, 90.0, 130.0, 100.0, 124.0, 106.0, 118.0, 111.0, 125.0],
        candles_per_leg: 6,
    },
    Sample {
        slug: "bullish-flag",
        name: "Bullish flag",
        waypoints: &[
            100.0, 102.0, 98.0, 100.0, 97.0, 125.0, 120.0, 122.0, 118.0, 130.0,
        ],
        candles_per_leg: 4,
    },
    Sample {
        slug: "bearish-flag",
        name: "Bearish flag",
        waypoints: &[
            120.0, 118.0, 122.0, 120.0, 123.0, 95.0, 100.0, 98.0, 102.0, 90.0,
        ],
        candles_per_leg: 4,
    },
];

pub fn find(slug: &str) -> Option<&'static Sample> {
    SAMPLES.iter().find(|s| s.slug == slug)
}

/// Builds candles that walk in straight lines between `waypoints`,
/// `candles_per_leg` candles per segment. Each candle opens at the
/// previous close; highs and lows extend 0.2% beyond the body, so equal
/// prices produce equal highs and lows.
pub fn candles_from_path(waypoints: &[f64], candles_per_leg: usize) -> Vec<Candle> {
    let per_leg = candles_per_leg.max(1);
    let mut values = Vec::new();
    for pair in waypoints.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        for step in 0..per_leg {
            values.push(from + (to - from) * step as f64 / per_leg as f64);
        }
    }
    if let Some(&last) = waypoints.last() {
        values.push(last);
    }
    values
        .windows(2)
        .map(|pair| {
            let (open, close) = (pair[0], pair[1]);
            let top = open.max(close);
            let bottom = open.min(close);
            Candle {
                open,
                high: top * 1.002,
                low: bottom * 0.998,
                close,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::candle::validate_series;

    #[test]
    fn path_candles_are_valid_and_connected() {
        let candles = candles_from_path(&[100.0, 120.0, 90.0], 5);
        assert_eq!(candles.len(), 10);
        assert_eq!(candles[0].open, 100.0);
        assert_eq!(candles[4].close, 120.0);
        assert_eq!(candles[9].close, 90.0);
        for pair in candles.windows(2) {
            assert_eq!(pair[0].close, pair[1].open);
        }
        for c in &candles {
            c.validate().unwrap();
        }
    }

    #[test]
    fn every_sample_is_a_valid_series() {
        for sample in SAMPLES {
            let candles = sample.candles();
            validate_series(&candles).unwrap_or_else(|e| panic!("{}: {e}", sample.slug));
            assert_eq!(sample.times().len(), candles.len());
            assert!(find(sample.slug).is_some());
        }
        assert_eq!(sample_time(0), "2026-01-01 00:00");
        assert_eq!(sample_time(25), "2026-01-02 01:00");
    }
}
