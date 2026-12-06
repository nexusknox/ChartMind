//! OHLC candles, the checks every series must pass before analysis, and
//! the average true range used to scale every tolerance in the engine.

/// The fewest candles the engine will analyse. Shorter series cannot hold
/// even the smallest pattern plus the candles needed to confirm swings.
pub const MIN_CANDLES: usize = 20;

/// The most candles analysed in one call. Keeps the work per request
/// bounded.
pub const MAX_CANDLES: usize = 5000;

/// Number of candles averaged for the average true range.
pub const ATR_PERIOD: usize = 14;

/// One open-high-low-close candle. Candles are identified by their
/// position (index) in the series, oldest first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

/// Why a single candle was rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CandleError {
    #[error("{field} is not a finite number")]
    NotFinite { field: &'static str },
    #[error("{field} must be greater than zero")]
    NotPositive { field: &'static str },
    #[error("high is below the open, close or low")]
    HighTooLow,
    #[error("low is above the open or close")]
    LowTooHigh,
}

/// Why a whole series was rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SeriesError {
    #[error("at least {min} candles are needed, got {got}")]
    TooFew { got: usize, min: usize },
    #[error("at most {max} candles can be analysed at once, got {got}")]
    TooMany { got: usize, max: usize },
    /// `index` is zero-based.
    #[error("candle {} is invalid: {source}", index + 1)]
    InvalidCandle { index: usize, source: CandleError },
}

impl Candle {
    /// Builds a candle, rejecting impossible values.
    pub fn new(open: f64, high: f64, low: f64, close: f64) -> Result<Self, CandleError> {
        let candle = Candle {
            open,
            high,
            low,
            close,
        };
        candle.validate()?;
        Ok(candle)
    }

    /// Checks that every price is a positive, finite number and that the
    /// high and low really bound the open and close.
    pub fn validate(&self) -> Result<(), CandleError> {
        for (field, value) in [
            ("open", self.open),
            ("high", self.high),
            ("low", self.low),
            ("close", self.close),
        ] {
            if !value.is_finite() {
                return Err(CandleError::NotFinite { field });
            }
            if value <= 0.0 {
                return Err(CandleError::NotPositive { field });
            }
        }
        if self.high < self.open.max(self.close).max(self.low) {
            return Err(CandleError::HighTooLow);
        }
        if self.low > self.open.min(self.close) {
            return Err(CandleError::LowTooHigh);
        }
        Ok(())
    }

    /// True range: the candle's range extended to the previous close, so
    /// gaps count as movement.
    pub fn true_range(&self, prev_close: Option<f64>) -> f64 {
        match prev_close {
            Some(prev) => self.high.max(prev) - self.low.min(prev),
            None => self.high - self.low,
        }
    }
}

/// Checks the length of the series and every candle in it.
pub fn validate_series(candles: &[Candle]) -> Result<(), SeriesError> {
    if candles.len() < MIN_CANDLES {
        return Err(SeriesError::TooFew {
            got: candles.len(),
            min: MIN_CANDLES,
        });
    }
    if candles.len() > MAX_CANDLES {
        return Err(SeriesError::TooMany {
            got: candles.len(),
            max: MAX_CANDLES,
        });
    }
    for (index, candle) in candles.iter().enumerate() {
        candle
            .validate()
            .map_err(|source| SeriesError::InvalidCandle { index, source })?;
    }
    Ok(())
}

/// Average true range at every candle: the mean true range of that candle
/// and up to `ATR_PERIOD - 1` candles before it.
///
/// Pattern rules measure sizes in multiples of this value, so the same
/// rules work for a coin priced at 0.5 and one priced at 90,000.
pub fn average_true_range(candles: &[Candle]) -> Vec<f64> {
    let ranges: Vec<f64> = candles
        .iter()
        .enumerate()
        .map(|(i, c)| c.true_range(i.checked_sub(1).map(|p| candles[p].close)))
        .collect();
    let mut out = Vec::with_capacity(ranges.len());
    let mut sum = 0.0;
    for i in 0..ranges.len() {
        sum += ranges[i];
        if i >= ATR_PERIOD {
            sum -= ranges[i - ATR_PERIOD];
        }
        let count = (i + 1).min(ATR_PERIOD);
        out.push(sum / count as f64);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(o: f64, h: f64, l: f64, cl: f64) -> Candle {
        Candle {
            open: o,
            high: h,
            low: l,
            close: cl,
        }
    }

    #[test]
    fn accepts_a_normal_candle() {
        assert!(Candle::new(10.0, 12.0, 9.0, 11.0).is_ok());
        // A candle with no movement at all is valid.
        assert!(Candle::new(10.0, 10.0, 10.0, 10.0).is_ok());
    }

    #[test]
    fn rejects_non_finite_and_non_positive_prices() {
        assert_eq!(
            Candle::new(f64::NAN, 12.0, 9.0, 11.0),
            Err(CandleError::NotFinite { field: "open" })
        );
        assert_eq!(
            Candle::new(10.0, f64::INFINITY, 9.0, 11.0),
            Err(CandleError::NotFinite { field: "high" })
        );
        assert_eq!(
            Candle::new(10.0, 12.0, -1.0, 11.0),
            Err(CandleError::NotPositive { field: "low" })
        );
        assert_eq!(
            Candle::new(10.0, 12.0, 9.0, 0.0),
            Err(CandleError::NotPositive { field: "close" })
        );
    }

    #[test]
    fn rejects_inconsistent_high_and_low() {
        // High below the close.
        assert_eq!(
            Candle::new(10.0, 10.5, 9.0, 11.0),
            Err(CandleError::HighTooLow)
        );
        // High below the low.
        assert_eq!(
            Candle::new(10.0, 10.0, 12.0, 10.0),
            Err(CandleError::HighTooLow)
        );
        // Low above the open.
        assert_eq!(
            Candle::new(10.0, 12.0, 10.5, 11.0),
            Err(CandleError::LowTooHigh)
        );
    }

    #[test]
    fn series_length_limits() {
        let one = c(10.0, 11.0, 9.0, 10.0);
        assert_eq!(
            validate_series(&vec![one; MIN_CANDLES - 1]),
            Err(SeriesError::TooFew {
                got: MIN_CANDLES - 1,
                min: MIN_CANDLES
            })
        );
        assert!(validate_series(&vec![one; MIN_CANDLES]).is_ok());
        assert_eq!(
            validate_series(&vec![one; MAX_CANDLES + 1]),
            Err(SeriesError::TooMany {
                got: MAX_CANDLES + 1,
                max: MAX_CANDLES
            })
        );
    }

    #[test]
    fn series_reports_the_bad_candle_position() {
        let mut candles = vec![c(10.0, 11.0, 9.0, 10.0); 25];
        candles[7] = c(10.0, 11.0, 9.0, f64::NAN);
        let err = validate_series(&candles).unwrap_err();
        assert_eq!(
            err,
            SeriesError::InvalidCandle {
                index: 7,
                source: CandleError::NotFinite { field: "close" }
            }
        );
        assert_eq!(
            err.to_string(),
            "candle 8 is invalid: close is not a finite number"
        );
    }

    #[test]
    fn true_range_includes_gaps() {
        let candle = c(20.0, 21.0, 19.0, 20.0);
        assert_eq!(candle.true_range(None), 2.0);
        // Gap up from 15: range stretches down to the previous close.
        assert_eq!(candle.true_range(Some(15.0)), 6.0);
    }

    #[test]
    fn atr_is_a_trailing_mean() {
        let mut candles = vec![c(10.0, 11.0, 9.0, 10.0); 20];
        candles[19] = c(10.0, 40.0, 9.0, 10.0);
        let atr = average_true_range(&candles);
        assert_eq!(atr.len(), 20);
        assert_eq!(atr[0], 2.0);
        assert_eq!(atr[18], 2.0);
        // Last value averages 13 ranges of 2 and one of 31.
        assert!((atr[19] - (13.0 * 2.0 + 31.0) / 14.0).abs() < 1e-9);
    }
}
