//! Reading OHLC candles from an uploaded CSV file.
//!
//! Accepted layouts, comma separated, oldest row first:
//!
//! * with a header row naming the columns: `open`, `high`, `low` and
//!   `close` are required, a time column (`time`, `date`, `datetime`,
//!   `timestamp` or `open_time`) is optional, other columns are ignored;
//! * without a header: `time,open,high,low,close[,...]` (five or more
//!   columns, which also matches Binance kline exports) or
//!   `open,high,low,close` (exactly four).
//!
//! Every row is checked: numbers must be finite and positive, the high and
//! low must bound the open and close, and numeric or ISO-style times must
//! increase.

use crate::patterns::candle::{Candle, MIN_CANDLES};

/// Largest accepted file.
pub const MAX_CSV_BYTES: usize = 512 * 1024;
/// Most candle rows in one file.
pub const MAX_ROWS: usize = 2000;
/// Most columns in a row.
const MAX_COLUMNS: usize = 20;
/// Longest time label kept.
const MAX_TIME_CHARS: usize = 40;

/// Candles read from a file, with a display label for each.
#[derive(Debug, Clone, PartialEq)]
pub struct CandleSeries {
    /// Time labels as written in the file, or `#1`, `#2`, … when the file
    /// has no time column.
    pub times: Vec<String>,
    pub candles: Vec<Candle>,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CsvError {
    #[error("The file is empty.")]
    Empty,
    #[error("The file is larger than {} KB.", MAX_CSV_BYTES / 1024)]
    TooLarge,
    #[error("The file is not UTF-8 text. Save it as a plain CSV file.")]
    NotText,
    #[error("The header row has no \"{0}\" column.")]
    MissingColumn(&'static str),
    #[error("Rows need four columns (open, high, low, close) or at least five (time first).")]
    WrongColumnCount,
    #[error(
        "The file has more than {MAX_ROWS} candle rows. Trim it to the most recent {MAX_ROWS}."
    )]
    TooManyRows,
    #[error("At least {MIN_CANDLES} candle rows are needed; the file has {0}.")]
    TooFewRows(usize),
    #[error("Line {line}: {message}")]
    Line { line: usize, message: String },
    #[error(
        "Rows must be in time order, oldest first (line {line} is not later than the row before)."
    )]
    OutOfOrder { line: usize },
}

/// Column positions of the fields we use.
struct Layout {
    time: Option<usize>,
    open: usize,
    high: usize,
    low: usize,
    close: usize,
    columns: usize,
}

fn split(line: &str) -> Vec<&str> {
    line.split(',')
        .map(|f| {
            let f = f.trim();
            f.strip_prefix('"')
                .and_then(|f| f.strip_suffix('"'))
                .unwrap_or(f)
                .trim()
        })
        .collect()
}

fn header_layout(fields: &[&str]) -> Result<Layout, CsvError> {
    let find = |names: &[&str]| {
        fields.iter().position(|f| {
            let f = f.to_ascii_lowercase().replace([' ', '-'], "_");
            names.contains(&f.as_str())
        })
    };
    let need = |name: &'static str| find(&[name]).ok_or(CsvError::MissingColumn(name));
    Ok(Layout {
        time: find(&["time", "date", "datetime", "timestamp", "open_time"]),
        open: need("open")?,
        high: need("high")?,
        low: need("low")?,
        close: need("close")?,
        columns: fields.len(),
    })
}

fn positional_layout(columns: usize) -> Result<Layout, CsvError> {
    match columns {
        4 => Ok(Layout {
            time: None,
            open: 0,
            high: 1,
            low: 2,
            close: 3,
            columns,
        }),
        5.. => Ok(Layout {
            time: Some(0),
            open: 1,
            high: 2,
            low: 3,
            close: 4,
            columns,
        }),
        _ => Err(CsvError::WrongColumnCount),
    }
}

fn number(field: &str, name: &str, line: usize) -> Result<f64, CsvError> {
    let value: f64 = field.parse().map_err(|_| CsvError::Line {
        line,
        message: format!("{name} \"{}\" is not a number", truncate(field, 20)),
    })?;
    if !value.is_finite() {
        return Err(CsvError::Line {
            line,
            message: format!("{name} is not a finite number"),
        });
    }
    Ok(value)
}

fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Order key for a time label: numbers compare numerically, ISO-style
/// dates (`2026-01-31…`) as text. Other formats are not checked.
#[derive(PartialEq, PartialOrd)]
enum TimeKey<'a> {
    Number(f64),
    Iso(&'a str),
}

fn time_key(label: &str) -> Option<TimeKey<'_>> {
    if let Ok(n) = label.parse::<f64>() {
        return n.is_finite().then_some(TimeKey::Number(n));
    }
    let b = label.as_bytes();
    let iso = b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit);
    iso.then_some(TimeKey::Iso(label))
}

/// Parses an uploaded CSV file into candles.
pub fn parse(bytes: &[u8]) -> Result<CandleSeries, CsvError> {
    if bytes.len() > MAX_CSV_BYTES {
        return Err(CsvError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| CsvError::NotText)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty());
    let Some((first_no, first)) = lines.next() else {
        return Err(CsvError::Empty);
    };
    let first_fields = split(first);
    if first_fields.len() > MAX_COLUMNS {
        return Err(CsvError::Line {
            line: first_no,
            message: format!("more than {MAX_COLUMNS} columns"),
        });
    }
    let has_header = first_fields.iter().any(|f| f.eq_ignore_ascii_case("open"));
    let layout = if has_header {
        header_layout(&first_fields)?
    } else {
        positional_layout(first_fields.len())?
    };

    let rows = std::iter::once((first_no, first))
        .filter(|_| !has_header)
        .chain(lines);
    let mut series = CandleSeries {
        times: Vec::new(),
        candles: Vec::new(),
    };
    for (line, row) in rows {
        if series.candles.len() == MAX_ROWS {
            return Err(CsvError::TooManyRows);
        }
        let fields = split(row);
        if fields.len() != layout.columns {
            return Err(CsvError::Line {
                line,
                message: format!(
                    "expected {} columns, found {}",
                    layout.columns,
                    fields.len()
                ),
            });
        }
        let open = number(fields[layout.open], "open", line)?;
        let high = number(fields[layout.high], "high", line)?;
        let low = number(fields[layout.low], "low", line)?;
        let close = number(fields[layout.close], "close", line)?;
        let candle = Candle::new(open, high, low, close).map_err(|e| CsvError::Line {
            line,
            message: e.to_string(),
        })?;

        let time = match layout.time {
            Some(col) => {
                let label = fields[col];
                if label.is_empty() {
                    return Err(CsvError::Line {
                        line,
                        message: "the time is empty".into(),
                    });
                }
                if label.chars().count() > MAX_TIME_CHARS || label.chars().any(char::is_control) {
                    return Err(CsvError::Line {
                        line,
                        message: "the time is too long or contains control characters".into(),
                    });
                }
                if let (Some(prev), Some(key)) = (
                    series.times.last().and_then(|p| time_key(p)),
                    time_key(label),
                ) && key <= prev
                {
                    return Err(CsvError::OutOfOrder { line });
                }
                label.to_owned()
            }
            None => format!("#{}", series.candles.len() + 1),
        };
        series.times.push(time);
        series.candles.push(candle);
    }

    if series.candles.len() < MIN_CANDLES {
        return Err(CsvError::TooFewRows(series.candles.len()));
    }
    Ok(series)
}

/// Writes candles in the format [`parse`] reads, with a header row.
pub fn to_csv(times: &[String], candles: &[Candle]) -> String {
    let mut out = String::from("time,open,high,low,close\n");
    for (time, c) in times.iter().zip(candles) {
        out.push_str(&format!(
            "{time},{:.4},{:.4},{:.4},{:.4}\n",
            c.open, c.high, c.low, c.close
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patterns::samples::SAMPLES;

    fn rows(n: usize) -> String {
        (0..n)
            .map(|i| {
                let base = 100.0 + i as f64;
                format!(
                    "{},{},{},{},{}\n",
                    1_700_000_000 + i * 60,
                    base,
                    base + 2.0,
                    base - 1.0,
                    base + 1.0
                )
            })
            .collect()
    }

    #[test]
    fn reads_a_headerless_file_with_times() {
        let series = parse(rows(25).as_bytes()).unwrap();
        assert_eq!(series.candles.len(), 25);
        assert_eq!(series.times[0], "1700000000");
        assert_eq!(series.candles[0].high, 102.0);
    }

    #[test]
    fn reads_a_header_in_any_order_and_ignores_extra_columns() {
        let mut csv = String::from("\u{feff}Date,Close,Volume,Low,High,Open\r\n");
        for i in 0..20 {
            csv.push_str(&format!("2026-01-{:02},11,500,9,12,10\r\n", i + 1));
        }
        let series = parse(csv.as_bytes()).unwrap();
        assert_eq!(series.times[19], "2026-01-20");
        assert_eq!(
            series.candles[0],
            Candle {
                open: 10.0,
                high: 12.0,
                low: 9.0,
                close: 11.0
            }
        );
    }

    #[test]
    fn four_columns_get_numbered_labels() {
        let csv = "10,12,9,11\n".repeat(20);
        let series = parse(csv.as_bytes()).unwrap();
        assert_eq!(series.times[0], "#1");
        assert_eq!(series.times[19], "#20");
    }

    #[test]
    fn quoted_fields_and_blank_lines_are_fine() {
        let mut csv = String::from("\"time\",\"open\",\"high\",\"low\",\"close\"\n\n");
        csv.push_str(&rows(20));
        csv.push_str("\n\n");
        assert_eq!(parse(csv.as_bytes()).unwrap().candles.len(), 20);
    }

    #[test]
    fn binance_kline_rows_are_accepted() {
        let row = |i: usize| {
            format!(
                "{},42000.1,42100.5,41900.0,42050.2,12.5,{},525000.0,100,6.1,256000.0,0\n",
                1_700_000_000_000u64 + i as u64 * 60_000,
                1_700_000_059_999u64 + i as u64 * 60_000
            )
        };
        let csv: String = (0..30).map(row).collect();
        let series = parse(csv.as_bytes()).unwrap();
        assert_eq!(series.candles.len(), 30);
        assert_eq!(series.candles[0].close, 42050.2);
    }

    #[test]
    fn rejects_bad_files() {
        assert_eq!(parse(b""), Err(CsvError::Empty));
        assert_eq!(parse(b"\n \n"), Err(CsvError::Empty));
        assert_eq!(parse(&[0xff, 0xfe, 0x00]), Err(CsvError::NotText));
        assert_eq!(
            parse(&vec![b'1'; MAX_CSV_BYTES + 1]),
            Err(CsvError::TooLarge)
        );
        assert_eq!(parse(b"1,2,3\n"), Err(CsvError::WrongColumnCount));
        assert_eq!(
            parse(b"time,open,high,close\n1,2,3,2\n"),
            Err(CsvError::MissingColumn("low"))
        );
        assert_eq!(parse(rows(5).as_bytes()), Err(CsvError::TooFewRows(5)));
        assert_eq!(
            parse(rows(MAX_ROWS + 1).as_bytes()),
            Err(CsvError::TooManyRows)
        );
    }

    #[test]
    fn rejects_bad_rows_with_their_line_number() {
        let mut csv = rows(10);
        csv.push_str("1700009999,abc,2,1,1\n");
        let err = parse(csv.as_bytes()).unwrap_err();
        assert_eq!(err.to_string(), "Line 11: open \"abc\" is not a number");

        for (bad, expect) in [
            ("1800000000,NaN,2,1,1", "open is not a finite number"),
            ("1800000000,inf,2,1,1", "open is not a finite number"),
            ("1800000000,1,2,-1,1", "low must be greater than zero"),
            (
                "1800000000,10,9,8,9.5",
                "high is below the open, close or low",
            ),
            ("1800000000,10,12,11,12", "low is above the open or close"),
            ("1800000000,10,12,9", "expected 5 columns, found 4"),
            (",10,12,9,11", "the time is empty"),
        ] {
            let csv = format!("{}{bad}\n", rows(20));
            let err = parse(csv.as_bytes()).unwrap_err();
            assert_eq!(err.to_string(), format!("Line 21: {expect}"), "{bad}");
        }
    }

    #[test]
    fn rejects_rows_out_of_time_order() {
        let mut csv = rows(20);
        csv.push_str("1600000000,10,12,9,11\n");
        assert_eq!(
            parse(csv.as_bytes()),
            Err(CsvError::OutOfOrder { line: 21 })
        );

        let dates = "2026-01-02,10,12,9,11\n2026-01-01,10,12,9,11\n";
        assert_eq!(
            parse(dates.as_bytes()),
            Err(CsvError::OutOfOrder { line: 2 })
        );
    }

    #[test]
    fn sample_csv_round_trips() {
        for sample in SAMPLES {
            let csv = to_csv(&sample.times(), &sample.candles());
            let series = parse(csv.as_bytes()).unwrap();
            assert_eq!(series.candles.len(), sample.candles().len());
            assert_eq!(series.times, sample.times());
        }
    }
}
