use crate::winhttp::http_get_with_headers;
use anyhow::{anyhow, Result};
use moonisle_core::state::{WeatherDayForecast, WeatherSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

const PROVINCE_CAPITALS: &[(&str, &str)] = &[
    ("北京", "北京"),
    ("天津", "天津"),
    ("上海", "上海"),
    ("重庆", "重庆"),
    ("河北", "石家庄"),
    ("山西", "太原"),
    ("辽宁", "沈阳"),
    ("吉林", "长春"),
    ("黑龙江", "哈尔滨"),
    ("江苏", "南京"),
    ("浙江", "杭州"),
    ("安徽", "合肥"),
    ("福建", "福州"),
    ("江西", "南昌"),
    ("山东", "济南"),
    ("河南", "郑州"),
    ("湖北", "武汉"),
    ("湖南", "长沙"),
    ("广东", "广州"),
    ("海南", "海口"),
    ("四川", "成都"),
    ("贵州", "贵阳"),
    ("云南", "昆明"),
    ("陕西", "西安"),
    ("甘肃", "兰州"),
    ("青海", "西宁"),
    ("台湾", "台北"),
    ("内蒙古", "呼和浩特"),
    ("广西", "南宁"),
    ("西藏", "拉萨"),
    ("宁夏", "银川"),
    ("新疆", "乌鲁木齐"),
    ("香港", "香港"),
    ("澳门", "澳门"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedWeather {
    query_city: String,
    city: String,
    temp_c: f32,
    feels_like_c: f32,
    humidity: u8,
    wind_kmh: f32,
    wmo_code: u8,
    is_day: bool,
    high_c: f32,
    low_c: f32,
    daily: Vec<CachedDay>,
    updated_at_sec: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedDay {
    label: String,
    date: String,
    wmo_code: u8,
    high_c: f32,
    low_c: f32,
    rain_pct: u8,
}

fn cache_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MoonIsle")
        .join("weather-cache.json")
}

pub fn wmo_describe(code: u8) -> &'static str {
    match code {
        0 => "晴",
        1 => "晴间多云",
        2 => "多云",
        3 => "阴",
        45 | 48 => "雾",
        51 | 53 => "毛毛雨",
        55 => "强毛毛雨",
        56 | 57 | 66 | 67 => "冻雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        77 => "米雪",
        80 => "阵雨",
        81 => "强阵雨",
        82 => "暴雨",
        85 => "阵雪",
        86 => "强阵雪",
        95 => "雷阵雨",
        96 | 99 => "雷暴冰雹",
        97 => "强雷阵雨",
        _ => "多云",
    }
}

pub fn wmo_icon_name(code: u8, is_day: bool) -> &'static str {
    match code {
        0 => {
            if is_day {
                "sun"
            } else {
                "moon"
            }
        }
        1 | 2 => {
            if is_day {
                "cloud-sun"
            } else {
                "moon"
            }
        }
        3 => "cloud",
        45 | 48 => "cloud-fog",
        51 | 53 | 55 | 56 | 57 | 61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => "cloud-rain",
        71 | 73 | 75 | 77 | 85 | 86 => "cloud-snow",
        95 | 96 | 97 | 99 => "cloud-lightning",
        _ => "cloud",
    }
}

pub fn load_cached_weather(city: &str) -> Option<WeatherSnapshot> {
    let raw = std::fs::read_to_string(cache_path()).ok()?;
    let c: CachedWeather = serde_json::from_str(&raw).ok()?;
    let want = city.trim();
    if !want.is_empty() && !c.query_city.eq_ignore_ascii_case(want) && !c.city.contains(want) {
        return None;
    }
    Some(WeatherSnapshot {
        loaded: true,
        city: c.city,
        temp_c: c.temp_c,
        feels_like_c: c.feels_like_c,
        humidity: c.humidity,
        wind_kmh: c.wind_kmh,
        wmo_code: c.wmo_code,
        is_day: c.is_day,
        condition: wmo_describe(c.wmo_code).into(),
        high_c: c.high_c,
        low_c: c.low_c,
        daily: c
            .daily
            .into_iter()
            .map(|d| WeatherDayForecast {
                label: d.label,
                date: d.date,
                wmo_code: d.wmo_code,
                high_c: d.high_c,
                low_c: d.low_c,
                rain_pct: d.rain_pct,
            })
            .collect(),
        updated_at_sec: c.updated_at_sec,
        error: String::new(),
    })
}

pub fn save_cached_weather(query_city: &str, snap: &WeatherSnapshot) {
    if !snap.loaded {
        return;
    }
    let p = cache_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let c = CachedWeather {
        query_city: query_city.trim().to_string(),
        city: snap.city.clone(),
        temp_c: snap.temp_c,
        feels_like_c: snap.feels_like_c,
        humidity: snap.humidity,
        wind_kmh: snap.wind_kmh,
        wmo_code: snap.wmo_code,
        is_day: snap.is_day,
        high_c: snap.high_c,
        low_c: snap.low_c,
        daily: snap
            .daily
            .iter()
            .map(|d| CachedDay {
                label: d.label.clone(),
                date: d.date.clone(),
                wmo_code: d.wmo_code,
                high_c: d.high_c,
                low_c: d.low_c,
                rain_pct: d.rain_pct,
            })
            .collect(),
        updated_at_sec: snap.updated_at_sec,
    };
    if let Ok(json) = serde_json::to_string(&c) {
        let _ = std::fs::write(p, json);
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn is_cjk(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

pub fn strip_admin_suffix(name: &str) -> &str {
    for suffix in ['市', '县', '区', '省'] {
        if let Some(base) = name.strip_suffix(suffix) {
            if is_cjk(name) && base.chars().count() >= 2 {
                return base;
            }
        }
    }
    name
}

fn province_capital(name: &str) -> Option<&'static str> {
    let short = [
        "维吾尔自治区",
        "壮族自治区",
        "回族自治区",
        "自治区",
        "特别行政区",
        "省",
        "市",
    ]
    .iter()
    .find_map(|s| name.strip_suffix(s))
    .unwrap_or(name);
    PROVINCE_CAPITALS
        .iter()
        .find(|(p, _)| *p == short)
        .map(|(_, c)| *c)
}

fn city_queries(name: &str) -> Vec<String> {
    let mut q = vec![name.to_string()];
    if name.chars().count() < 2 || !is_cjk(name) {
        return q;
    }
    let base = strip_admin_suffix(name);
    if let Some(cap) = province_capital(name).filter(|c| *c != base) {
        q.push(cap.to_string());
    }
    if base != name {
        q.push(base.to_string());
    } else if !name.ends_with('州') {
        q.push(format!("{name}市"));
    }
    q
}

fn locate_by_ip() -> Result<(f64, f64, String)> {
    let headers = "Accept: application/json\r\n";
    if let Ok(body) = http_get_with_headers("https://ipwho.is/?lang=zh-CN", headers, 6_000) {
        if let Ok(v) = serde_json::from_str::<Value>(&body) {
            if v["success"].as_bool().unwrap_or(false) {
                if let (Some(lat), Some(lon)) = (v["latitude"].as_f64(), v["longitude"].as_f64()) {
                    let label = ["city", "region", "country"]
                        .iter()
                        .find_map(|k| v[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
                        .unwrap_or("当地");
                    return Ok((lat, lon, label.to_string()));
                }
            }
        }
    }
    let body = http_get_with_headers("https://free.freeipapi.com/api/v1/json", headers, 6_000)?;
    let v: Value = serde_json::from_str(&body)?;
    let lat = v["latitude"].as_f64().ok_or_else(|| anyhow!("missing lat"))?;
    let lon = v["longitude"].as_f64().ok_or_else(|| anyhow!("missing lon"))?;
    let label = ["cityName", "regionName", "countryName"]
        .iter()
        .find_map(|k| v[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("当地");
    Ok((lat, lon, label.to_string()))
}

fn geocode_city(city: &str) -> Result<(f64, f64, String)> {
    let headers = "Accept: application/json\r\n";
    let base = strip_admin_suffix(city);
    let mut best: Option<(bool, u64, f64, f64, String)> = None;
    for q in city_queries(city) {
        let url = format!(
            "https://geocoding-api.open-meteo.com/v1/search?name={}&count=6&language=zh&format=json",
            url_encode(&q)
        );
        let Ok(body) = http_get_with_headers(&url, headers, 6_000) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let Some(items) = v["results"].as_array() else {
            continue;
        };
        for item in items {
            let fcode = item["feature_code"].as_str().unwrap_or_default();
            if ["AIR", "RSTN", "BUS", "PRT", "HTL", "SCH", "HSP"]
                .iter()
                .any(|p| fcode.starts_with(p))
            {
                continue;
            }
            let (Some(name), Some(lat), Some(lon)) = (
                item["name"].as_str().map(str::trim),
                item["latitude"].as_f64(),
                item["longitude"].as_f64(),
            ) else {
                continue;
            };
            let exact = name == city || name == base || strip_admin_suffix(name) == base;
            let pop = item["population"].as_u64().unwrap_or(0);
            if best
                .as_ref()
                .is_none_or(|(b_ex, b_pop, _, _, _)| (exact, pop) > (*b_ex, *b_pop))
            {
                best = Some((exact, pop, lat, lon, name.to_string()));
            }
        }
        if best.as_ref().is_some_and(|(ex, _, _, _, _)| *ex) {
            break;
        }
    }
    best.map(|(_, _, lat, lon, name)| (lat, lon, name))
        .ok_or_else(|| anyhow!("未找到城市: {city}"))
}

fn day_label(index: usize, date: &str) -> String {
    use chrono::Datelike;
    match index {
        0 => "今天".into(),
        1 => "明天".into(),
        _ => chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map(|d| {
                format!(
                    "周{}",
                    ["一", "二", "三", "四", "五", "六", "日"]
                        [d.weekday().num_days_from_monday() as usize]
                )
            })
            .unwrap_or_else(|_| date.get(5..).unwrap_or("").to_string()),
    }
}

pub fn parse_open_meteo(city: &str, v: &Value) -> Result<WeatherSnapshot> {
    let cur = &v["current"];
    let temp_c = cur["temperature_2m"]
        .as_f64()
        .ok_or_else(|| anyhow!("missing temperature_2m"))? as f32;
    let feels_like_c = cur["apparent_temperature"].as_f64().unwrap_or(temp_c as f64) as f32;
    let humidity = cur["relative_humidity_2m"].as_u64().unwrap_or(0).min(100) as u8;
    let wind_kmh = cur["wind_speed_10m"].as_f64().unwrap_or(0.0) as f32;
    let wmo_code = cur["weather_code"].as_u64().unwrap_or(2) as u8;
    let is_day = cur["is_day"].as_u64().unwrap_or(1) != 0;

    let daily_v = &v["daily"];
    let dates = daily_v["time"].as_array();
    let codes = daily_v["weather_code"].as_array();
    let highs = daily_v["temperature_2m_max"].as_array();
    let lows = daily_v["temperature_2m_min"].as_array();
    let rains = daily_v["precipitation_probability_max"].as_array();

    let mut daily = Vec::new();
    if let Some(ds) = dates {
        for (i, d_val) in ds.iter().enumerate().take(5) {
            let date = d_val.as_str().unwrap_or_default().to_string();
            let high_c = highs
                .and_then(|a| a.get(i))
                .and_then(Value::as_f64)
                .unwrap_or(temp_c as f64) as f32;
            let low_c = lows
                .and_then(|a| a.get(i))
                .and_then(Value::as_f64)
                .unwrap_or(temp_c as f64) as f32;
            let code = codes
                .and_then(|a| a.get(i))
                .and_then(Value::as_u64)
                .unwrap_or(wmo_code as u64) as u8;
            let rain_pct = rains
                .and_then(|a| a.get(i))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(100) as u8;
            daily.push(WeatherDayForecast {
                label: day_label(i, &date),
                date,
                wmo_code: code,
                high_c,
                low_c,
                rain_pct,
            });
        }
    }
    let (high_c, low_c) = daily
        .first()
        .map(|d| (d.high_c, d.low_c))
        .unwrap_or((temp_c, temp_c));

    Ok(WeatherSnapshot {
        loaded: true,
        city: city.to_string(),
        temp_c,
        feels_like_c,
        humidity,
        wind_kmh,
        wmo_code,
        is_day,
        condition: wmo_describe(wmo_code).into(),
        high_c,
        low_c,
        daily,
        updated_at_sec: chrono::Local::now().timestamp(),
        error: String::new(),
    })
}

pub fn fetch_weather(city: &str) -> Result<WeatherSnapshot> {
    let trimmed = city.trim();
    let (lat, lon, label) = if trimmed.is_empty() {
        locate_by_ip()?
    } else {
        geocode_city(trimmed)?
    };
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,relative_humidity_2m,apparent_temperature,is_day,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&timezone=auto&forecast_days=5"
    );
    let body = http_get_with_headers(&url, "Accept: application/json\r\n", 8_000)?;
    let v: Value = serde_json::from_str(&body)?;
    let snap = parse_open_meteo(&label, &v)?;
    save_cached_weather(trimmed, &snap);
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_wmo_codes_and_strips_suffixes() {
        assert_eq!(wmo_describe(0), "晴");
        assert_eq!(wmo_icon_name(0, true), "sun");
        assert_eq!(wmo_icon_name(0, false), "moon");
        assert_eq!(wmo_icon_name(63, true), "cloud-rain");
        assert_eq!(wmo_icon_name(95, true), "cloud-lightning");
        assert_eq!(strip_admin_suffix("杭州市"), "杭州");
        assert_eq!(strip_admin_suffix("津市"), "津市");
    }

    #[test]
    fn parses_open_meteo_payload() {
        let sample = serde_json::json!({
            "current": {
                "temperature_2m": 22.4,
                "apparent_temperature": 21.8,
                "relative_humidity_2m": 58,
                "wind_speed_10m": 11.2,
                "weather_code": 1,
                "is_day": 1
            },
            "daily": {
                "time": ["2026-12-22", "2026-12-23"],
                "weather_code": [1, 61],
                "temperature_2m_max": [24.0, 19.5],
                "temperature_2m_min": [14.0, 11.0],
                "precipitation_probability_max": [10, 80]
            }
        });
        let snap = parse_open_meteo("杭州", &sample).unwrap();
        assert!(snap.loaded);
        assert_eq!(snap.city, "杭州");
        assert_eq!(snap.condition, "晴间多云");
        assert_eq!(snap.daily.len(), 2);
        assert_eq!(snap.daily[0].label, "今天");
        assert_eq!(snap.daily[1].label, "明天");
        assert_eq!(snap.daily[1].rain_pct, 80);
    }
}
