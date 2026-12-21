use chrono::{Datelike, NaiveDate};

/// Compact 1900..=2100 Chinese lunar year bit-packed calendar data.
/// Bit 0..=3: leap month (0 = no leap month)
/// Bit 4..=15: 12 normal months (1 = 30 days, 0 = 29 days, bit 15 = month 1)
/// Bit 16: leap month length (1 = 30 days, 0 = 29 days)
const LUNAR_INFO: &[u32] = &[
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2,
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977,
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970,
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950,
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557,
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5d0, 0x14573, 0x052d0, 0x0a9a8, 0x0e950, 0x06aa0,
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0,
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b5a0, 0x195a6,
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570,
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5, 0x092e0,
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5,
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930,
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530,
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45,
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0,
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0,
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4,
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0,
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160,
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252,
    0x0d520,
];

const STEMS: &[&str] = &["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const BRANCHES: &[&str] = &["子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥"];
const ZODIACS: &[&str] = &["鼠", "牛", "虎", "兔", "龙", "蛇", "马", "羊", "猴", "鸡", "狗", "猪"];
const MONTHS: &[&str] = &[
    "", "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "腊月",
];
const DAYS: &[&str] = &[
    "", "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十",
    "十一", "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十",
    "廿一", "廿二", "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
];

#[derive(Debug, Clone)]
pub struct LunarDate {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub is_leap: bool,
    pub gan_zhi: String,
    pub zodiac: &'static str,
    pub month_name: String,
    pub day_name: &'static str,
    pub festival: Option<&'static str>,
    pub short_label: String,
    pub full_text: String,
}

fn leap_month(year: i32) -> u32 {
    LUNAR_INFO[(year - 1900) as usize] & 0xf
}

fn leap_days(year: i32) -> i64 {
    if leap_month(year) != 0 {
        if (LUNAR_INFO[(year - 1900) as usize] & 0x10000) != 0 {
            30
        } else {
            29
        }
    } else {
        0
    }
}

fn month_days(year: i32, month: u32) -> i64 {
    if (LUNAR_INFO[(year - 1900) as usize] & (0x10000 >> month)) != 0 {
        30
    } else {
        29
    }
}

fn year_days(year: i32) -> i64 {
    let mut sum = 348;
    let info = LUNAR_INFO[(year - 1900) as usize];
    let mut mask = 0x8000;
    while mask > 0x8 {
        if (info & mask) != 0 {
            sum += 1;
        }
        mask >>= 1;
    }
    sum + leap_days(year)
}

pub fn solar_to_lunar(date: NaiveDate) -> Option<LunarDate> {
    if date.year() < 1900 || date.year() > 2100 {
        return None;
    }
    let base = NaiveDate::from_ymd_opt(1900, 1, 31)?;
    let mut offset = (date - base).num_days();
    if offset < 0 {
        return None;
    }

    let mut year = 1900;
    while year <= 2100 {
        let yd = year_days(year);
        if offset < yd {
            break;
        }
        offset -= yd;
        year += 1;
    }
    if year > 2100 {
        return None;
    }

    let leap = leap_month(year);
    let mut is_leap = false;
    let mut month = 1u32;
    while month <= 12 {
        let md = if is_leap {
            leap_days(year)
        } else {
            month_days(year, month)
        };
        if offset < md {
            break;
        }
        offset -= md;
        if leap > 0 && month == leap && !is_leap {
            is_leap = true;
        } else {
            if is_leap {
                is_leap = false;
            }
            month += 1;
        }
    }
    let day = (offset + 1) as u32;
    let stem = STEMS[((year - 4).rem_euclid(10)) as usize];
    let branch = BRANCHES[((year - 4).rem_euclid(12)) as usize];
    let zodiac = ZODIACS[((year - 4).rem_euclid(12)) as usize];
    let gan_zhi = format!("{stem}{branch}");
    let month_name = if is_leap {
        format!("闰{}", MONTHS[month as usize])
    } else {
        MONTHS[month as usize].to_string()
    };
    let day_name = DAYS[day as usize];

    let festival = if !is_leap {
        match (month, day) {
            (1, 1) => Some("春节"),
            (1, 15) => Some("元宵"),
            (2, 2) => Some("龙抬头"),
            (5, 5) => Some("端午"),
            (7, 7) => Some("七夕"),
            (8, 15) => Some("中秋"),
            (9, 9) => Some("重阳"),
            (12, 8) => Some("腊八"),
            (12, 23) => Some("小年"),
            (12, d) if d >= 29 && d as i64 == month_days(year, 12) => Some("除夕"),
            _ => None,
        }
    } else {
        None
    };

    let short_label = if let Some(f) = festival {
        f.to_string()
    } else if day == 1 {
        month_name.clone()
    } else {
        day_name.to_string()
    };
    let full_text = format!(
        "农历{gan_zhi}{zodiac}年 {month_name}{day_name}{}",
        festival.map(|f| format!(" · {f}")).unwrap_or_default()
    );

    Some(LunarDate {
        year,
        month,
        day,
        is_leap,
        gan_zhi,
        zodiac,
        month_name,
        day_name,
        festival,
        short_label,
        full_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_spring_festival_2026() {
        // 2026-02-17 is Chinese New Year (丙午马年 正月初一)
        let d = NaiveDate::from_ymd_opt(2026, 2, 17).unwrap();
        let l = solar_to_lunar(d).unwrap();
        assert_eq!(l.year, 2026);
        assert_eq!(l.month, 1);
        assert_eq!(l.day, 1);
        assert_eq!(l.gan_zhi, "丙午");
        assert_eq!(l.zodiac, "马");
        assert_eq!(l.festival, Some("春节"));
    }
}
