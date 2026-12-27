//! The city of the weather. It is chosen in a glass menu with a field to type in, which
//! shows what Open-Meteo finds with that name, and it is kept in the registry with its
//! coordinates. Without a city there is no weather, and nothing is downloaded.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::POINT;

use crate::glassmenu::{self, Entry, Popup};
use crate::i18n::{self, t};
use crate::{ellipsize, settings, weather};

/// How many cities the menu shows.
const MAX_CITIES: usize = 6;
/// How long to wait after a letter before looking (ms), not to ask for every one of them.
const TYPING_MS: u64 = 250;
const ID_NONE: i32 = 1;
const ID_CITY: i32 = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct City {
    pub name: String,
    /// Region and country, to tell apart the ones with the same name.
    place: String,
    /// Just as Open-Meteo writes them, since they only go back to it.
    pub latitude: String,
    pub longitude: String,
}

impl City {
    pub fn saved() -> Option<City> {
        let number = |name| settings::get_text(name).filter(|s| s.parse::<f32>().is_ok());
        Some(City {
            name: settings::get_text("weather_city")?,
            place: String::new(),
            latitude: number("weather_latitude")?,
            longitude: number("weather_longitude")?,
        })
    }

    fn save(&self) {
        settings::set_text("weather_city", &self.name);
        settings::set_text("weather_latitude", &self.latitude);
        settings::set_text("weather_longitude", &self.longitude);
    }

    fn forget() {
        for name in ["weather_city", "weather_latitude", "weather_longitude"] {
            settings::remove(name);
        }
    }
}

/// What the menu shows below the field.
enum Found {
    Nothing,
    Cities(Vec<City>),
    Offline,
}

/// The search that counts is the last one, and what it found.
static LAST_SEARCH: AtomicU32 = AtomicU32::new(0);
static ANSWER: Mutex<Option<(u32, Found)>> = Mutex::new(None);

/// Asks for the city with a menu at `at`. Says whether something has changed.
pub fn pick(at: POINT, light: bool) -> bool {
    let has_city = City::saved().is_some();
    let mut found = Found::Nothing;
    let Some(mut popup) = Popup::open(entries(&found, has_city, ""), at, false, light) else {
        return false;
    };
    loop {
        let choice = popup.run();
        match choice.id {
            ID_NONE => {
                City::forget();
                return true;
            }
            id if id >= ID_CITY => {
                let Found::Cities(cities) = &found else {
                    return false;
                };
                let Some(city) = cities.get((id - ID_CITY) as usize) else {
                    return false;
                };
                city.save();
                return true;
            }
            _ if choice.typed => {
                let turn = LAST_SEARCH.fetch_add(1, Ordering::SeqCst) + 1;
                let text = popup.text().trim().to_string();
                if text.chars().count() < 2 {
                    found = Found::Nothing;
                } else {
                    search(turn, text, popup.waker());
                }
            }
            _ if choice.woken => {
                let answer = ANSWER.lock().unwrap().take();
                if let Some((turn, answer)) = answer {
                    if turn == LAST_SEARCH.load(Ordering::SeqCst) {
                        found = answer;
                    }
                }
            }
            _ => return false,
        }
        let text = popup.text();
        popup.set_entries(entries(&found, has_city, text.trim()));
    }
}

fn entries(found: &Found, has_city: bool, text: &str) -> Vec<Entry> {
    let mut entries = vec![Entry::Field(t("Search for your city", "Busca tu ciudad"))];
    match found {
        Found::Cities(cities) if !cities.is_empty() => {
            entries.push(Entry::Separator);
            for (i, city) in cities.iter().enumerate() {
                let name = ellipsize(&city.name, 26);
                let room = 44 - name.chars().count();
                entries.push(Entry::item(ID_CITY + i as i32, name).hint(ellipsize(&city.place, room)));
            }
        }
        Found::Cities(_) => entries.push(Entry::Header(t("No city with that name", "Ninguna ciudad con ese nombre").into())),
        Found::Offline => entries.push(Entry::Header(t("No connection", "Sin conexión").into())),
        Found::Nothing if has_city && text.is_empty() => {
            entries.push(Entry::Separator);
            entries.push(Entry::item(ID_NONE, t("Do not show the weather", "No mostrar el tiempo")));
        }
        Found::Nothing => {}
    }
    entries
}

/// Looks for the cities with that name in a thread and wakes the menu up when it knows.
fn search(turn: u32, name: String, waker: glassmenu::Waker) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(TYPING_MS));
        let current = || LAST_SEARCH.load(Ordering::SeqCst) == turn;
        if !current() {
            return;
        }
        let path = format!(
            "/v1/search?name={}&count={MAX_CITIES}&language={}&format=json",
            escape(&name),
            escape(&i18n::code())
        );
        let found = match weather::get("geocoding-api.open-meteo.com", &path) {
            Some(body) => Found::Cities(parse(&body)),
            None => Found::Offline,
        };
        if current() {
            *ANSWER.lock().unwrap() = Some((turn, found));
            waker.wake();
        }
    });
}

/// A text inside of an address (`San José` → `San%20Jos%C3%A9`).
fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn parse(body: &str) -> Vec<City> {
    let Some(start) = body.find("\"results\":[") else {
        return Vec::new();
    };
    objects(&body[start..])
        .into_iter()
        .filter_map(|city| {
            let mut place: Vec<String> =
                ["admin1", "country"].iter().filter_map(|key| text_of(city, key)).collect();
            place.dedup();
            Some(City {
                name: text_of(city, "name")?,
                place: place.join(", "),
                latitude: number_of(city, "latitude")?,
                longitude: number_of(city, "longitude")?,
            })
        })
        .take(MAX_CITIES)
        .collect()
}

/// The objects of the first list of the text.
fn objects(json: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0, 0);
    let (mut in_text, mut escaped) = (false, false);
    for (i, c) in json.char_indices().skip_while(|(_, c)| *c != '[') {
        if in_text {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_text = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_text = true,
            '[' | '{' => {
                depth += 1;
                if depth == 2 {
                    start = i;
                }
            }
            ']' | '}' => {
                depth -= 1;
                if depth == 1 {
                    out.push(&json[start..=i]);
                }
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    out
}

fn value_of<'a>(object: &'a str, key: &str) -> Option<&'a str> {
    let tag = format!("\"{key}\":");
    Some(object[object.find(&tag)? + tag.len()..].trim_start())
}

fn number_of(object: &str, key: &str) -> Option<String> {
    let value = value_of(object, key)?;
    let value = &value[..value.find([',', '}'])?];
    value.trim().parse::<f32>().ok().map(|_| value.trim().to_string())
}

fn text_of(object: &str, key: &str) -> Option<String> {
    let mut chars = value_of(object, key)?.strip_prefix('"')?.chars();
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(out).filter(|s| !s.trim().is_empty()),
            '\\' => match chars.next()? {
                'u' => {
                    let code: String = chars.by_ref().take(4).collect();
                    out.push(u32::from_str_radix(&code, 16).ok().and_then(char::from_u32).unwrap_or(' '));
                }
                'n' | 't' | 'r' | 'b' | 'f' => out.push(' '),
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_cities() {
        let body = r#"{"results":[{"id":1,"name":"Paris","latitude":48.85341,"longitude":2.3488,"elevation":42.0,"country_code":"FR","postcodes":["75001","75002"],"country":"France","admin1":"Île-de-France"},{"id":2,"name":"Paris","latitude":33.66094,"longitude":-95.55551,"country":"United States","admin1":"Texas"},{"id":3,"name":"Monaco","latitude":43.7,"longitude":7.4,"country":"Monaco"}],"generationtime_ms":0.7}"#;
        let cities = parse(body);
        assert_eq!(cities.len(), 3);
        assert_eq!(cities[0].name, "Paris");
        assert_eq!(cities[0].place, "Île-de-France, France");
        assert_eq!((cities[1].latitude.as_str(), cities[1].longitude.as_str()), ("33.66094", "-95.55551"));
        assert_eq!(cities[2].place, "Monaco");
    }

    #[test]
    fn nothing_found_or_something_else() {
        assert!(parse(r#"{"generationtime_ms":0.4}"#).is_empty());
        assert!(parse("<html>").is_empty());
        assert!(parse(r#"{"results":[{"name":"No coordinates"}]}"#).is_empty());
    }

    #[test]
    fn texts_with_quotes_and_brackets() {
        let object = r#"{"name":"The \"new\" ]}, \u00e9","latitude":1,"longitude":2}"#;
        assert_eq!(text_of(object, "name").unwrap(), "The \"new\" ]}, é");
        assert_eq!(objects(&format!("[{object},{object}]")), vec![object, object]);
    }

    #[test]
    fn addresses() {
        assert_eq!(escape("San José"), "San%20Jos%C3%A9");
        assert_eq!(escape("a&b=c"), "a%26b%3Dc");
    }
}
