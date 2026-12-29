//! 日期時間函數。

use jiff::{Span, Timestamp, Unit, ZonedDateTime, fmt::strtime, tz::TimeZone};

use super::{
    CallCx, FunctionError, Signature,
    builtin::{Builtin, Constants, body, constant_text, function, invalid, mismatch, prepared},
};
use crate::{schema::Type, value::Value};

pub(super) fn all() -> Vec<Builtin> {
    vec![
        function(Signature::new("now").overload([], Type::Timestamp), |cx, _| {
            Ok(Value::Timestamp(cx.now))
        }),
        timestamp(),
        from_epoch("from_seconds", Timestamp::from_second),
        from_epoch("from_millis", Timestamp::from_millisecond),
        function(Signature::new("to_millis").overload([Type::Timestamp], Type::Int), |_, args| {
            let [Value::Timestamp(time)] = args else { return Err(mismatch()) };
            Ok(Value::Int(time.as_millisecond()))
        }),
        function(
            Signature::new("total_seconds").overload([Type::Duration], Type::Float),
            |_, args| {
                let [Value::Duration(duration)] = args else { return Err(mismatch()) };
                Ok(Value::Float(duration.as_secs_f64()))
            },
        ),
        local("date", Type::Timestamp, |time| {
            let start = time.start_of_day().map_err(|_| FunctionError::Overflow)?;
            Ok(Value::Timestamp(start.timestamp()))
        }),
        local("year", Type::Int, |time| Ok(Value::Int(time.year().into()))),
        local("month", Type::Int, |time| Ok(Value::Int(time.month().into()))),
        local("day", Type::Int, |time| Ok(Value::Int(time.day().into()))),
        local("hour", Type::Int, |time| Ok(Value::Int(time.hour().into()))),
        local("weekday", Type::Int, |time| {
            Ok(Value::Int(time.weekday().to_monday_one_offset().into()))
        }),
        date_add(),
        date_diff(),
        format(),
    ]
}

/// 可省略的時區參數。
enum Zone {
    /// 沒寫，使用求值時指定的時區
    Default,
    Fixed(TimeZone),
    /// 執行期才知道，值是參數的位置
    Argument(usize),
}

impl Zone {
    fn prepare(consts: Constants<'_>, index: usize) -> Result<Self, FunctionError> {
        match consts.get(index) {
            None => Ok(Self::Default),
            Some(Some(Value::Str(name))) => TimeZone::get(name)
                .map(Self::Fixed)
                .map_err(|_| invalid(index, format!("沒有時區 \"{name}\""))),
            Some(_) => Ok(Self::Argument(index)),
        }
    }

    fn localize(
        &self,
        time: Timestamp,
        cx: &CallCx<'_>,
        args: &[Value<'_>],
    ) -> Result<ZonedDateTime, FunctionError> {
        let zone = match self {
            Self::Default => cx.tz.clone(),
            Self::Fixed(zone) => zone.clone(),
            Self::Argument(index) => {
                let Some(Value::Str(name)) = args.get(*index) else { return Err(mismatch()) };
                TimeZone::get(name)
                    .map_err(|_| FunctionError::Failed("unknown time zone".into()))?
            }
        };
        Ok(time.to_zoned_datetime(zone))
    }
}

/// 同一組參數，最後可以多一個時區名稱。
fn with_zone(name: &str, params: &[Type], ret: Type) -> Signature {
    let zoned: Vec<_> = params.iter().cloned().chain([Type::String]).collect();
    Signature::new(name).overload(params, ret.clone()).overload(zoned, ret)
}

/// `name(ts, [tz])`
fn local(
    name: &str,
    ret: Type,
    read: fn(&ZonedDateTime) -> Result<Value<'static>, FunctionError>,
) -> Builtin {
    prepared(with_zone(name, &[Type::Timestamp], ret), move |consts| {
        let zone = Zone::prepare(consts, 1)?;
        Ok(body(move |cx, args| {
            let Some(Value::Timestamp(time)) = args.first() else { return Err(mismatch()) };
            read(&zone.localize(*time, cx, args)?)
        }))
    })
}

fn timestamp() -> Builtin {
    let signature = Signature::new("timestamp").overload([Type::String], Type::Timestamp);
    prepared(signature, |consts| {
        if let Some(Some(Value::Str(text))) = consts.first() {
            let time: Timestamp = text
                .parse()
                .map_err(|_| invalid(0, "時間要寫成 RFC 3339，例如 2026-01-02T03:04:05Z"))?;
            return Ok(body(move |_, _| Ok(Value::Timestamp(time))));
        }
        Ok(body(|_, args| {
            let [Value::Str(text)] = args else { return Err(mismatch()) };
            let time = text.parse().map_err(|_| {
                FunctionError::Conversion("string is not a valid RFC 3339 timestamp".into())
            })?;
            Ok(Value::Timestamp(time))
        }))
    })
}

fn from_epoch(name: &str, convert: fn(i64) -> Result<Timestamp, jiff::Error>) -> Builtin {
    let signature = Signature::new(name)
        .overload([Type::Int], Type::Timestamp)
        .overload([Type::UInt], Type::Timestamp);
    function(signature, move |_, args| {
        let count = match args {
            [Value::Int(count)] => *count,
            [Value::UInt(count)] => i64::try_from(*count).map_err(|_| FunctionError::Overflow)?,
            _ => return Err(mismatch()),
        };
        convert(count).map(Value::Timestamp).map_err(|_| FunctionError::Overflow)
    })
}

/// 可用的時間單位，由小到大。
const UNITS: [(&str, Unit); 7] = [
    ("second", Unit::Second),
    ("minute", Unit::Minute),
    ("hour", Unit::Hour),
    ("day", Unit::Day),
    ("week", Unit::Week),
    ("month", Unit::Month),
    ("year", Unit::Year),
];

fn constant_unit(consts: Constants<'_>, index: usize) -> Result<Unit, FunctionError> {
    let name = constant_text(consts, index, "時間單位")?;
    let unit = UNITS.iter().find(|(known, _)| *known == name).map(|(_, unit)| *unit);
    unit.ok_or_else(|| {
        let known = UNITS.map(|(name, _)| name).join("、");
        invalid(index, format!("沒有時間單位 \"{name}\"，可用的有 {known}"))
    })
}

fn date_add() -> Builtin {
    let params = [Type::Timestamp, Type::Int, Type::String];
    prepared(with_zone("date_add", &params, Type::Timestamp), |consts| {
        let unit = constant_unit(consts, 2)?;
        let zone = Zone::prepare(consts, 3)?;
        Ok(body(move |cx, args| {
            let [Value::Timestamp(time), Value::Int(count), ..] = args else {
                return Err(mismatch());
            };
            let time = zone.localize(*time, cx, args)?;
            let span = Span::new();
            let span = match unit {
                Unit::Year => span.try_years(*count),
                Unit::Month => span.try_months(*count),
                Unit::Week => span.try_weeks(*count),
                Unit::Day => span.try_days(*count),
                Unit::Hour => span.try_hours(*count),
                Unit::Minute => span.try_minutes(*count),
                _ => span.try_seconds(*count),
            };
            let result = span.and_then(|span| time.checked_add(span));
            let result = result.map_err(|_| FunctionError::Overflow)?;
            Ok(Value::Timestamp(result.timestamp()))
        }))
    })
}

fn date_diff() -> Builtin {
    let params = [Type::Timestamp, Type::Timestamp, Type::String];
    prepared(with_zone("date_diff", &params, Type::Int), |consts| {
        let unit = constant_unit(consts, 2)?;
        let zone = Zone::prepare(consts, 3)?;
        Ok(body(move |cx, args| {
            let [Value::Timestamp(end), Value::Timestamp(start), ..] = args else {
                return Err(mismatch());
            };
            let seconds = match unit {
                Unit::Second => Some(1),
                Unit::Minute => Some(60),
                Unit::Hour => Some(3600),
                _ => None,
            };
            if let Some(seconds) = seconds {
                let nanos = end.duration_since(*start).as_nanos() / (seconds * 1_000_000_000);
                let count = i64::try_from(nanos).map_err(|_| FunctionError::Overflow)?;
                return Ok(Value::Int(count));
            }
            // 由 start 往 end 數，與 `date_add(start, n, unit)` 的方向一致
            let start = zone.localize(*start, cx, args)?;
            let end = zone.localize(*end, cx, args)?;
            let span = start.until((unit, &end)).map_err(|_| FunctionError::Overflow)?;
            Ok(Value::Int(match unit {
                Unit::Year => span.get_years().into(),
                Unit::Month => span.get_months().into(),
                Unit::Week => span.get_weeks().into(),
                _ => span.get_days().into(),
            }))
        }))
    })
}

fn format() -> Builtin {
    let params = [Type::Timestamp, Type::String];
    prepared(with_zone("format", &params, Type::String), |consts| {
        let pattern = constant_text(consts, 1, "格式")?;
        let sample = Timestamp::UNIX_EPOCH.to_zoned_datetime(TimeZone::UTC);
        strtime::format(&pattern, &sample)
            .map_err(|error| invalid(1, format!("時間格式錯誤，{error}")))?;
        let zone = Zone::prepare(consts, 2)?;
        Ok(body(move |cx, args| {
            let Some(Value::Timestamp(time)) = args.first() else { return Err(mismatch()) };
            let text = strtime::format(&pattern, &zone.localize(*time, cx, args)?)
                .map_err(|_| FunctionError::Failed("cannot format this time".into()))?;
            Ok(Value::Str(text.into()))
        }))
    })
}
