//! Deterministic pattern recognition over OHLC candles.
//!
//! Everything here is plain computation: no I/O, no HTTP, no AI. The
//! engine finds swing points, checks explicit rules for each pattern and
//! reports what it found, with the candles and price levels involved and a
//! score built from named criteria.

pub mod candle;
pub mod samples;
pub mod swings;

pub use candle::{Candle, CandleError, SeriesError};
pub use swings::{Swing, SwingKind};
