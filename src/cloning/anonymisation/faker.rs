//! The fake values: the methods the page offers for a column, with their parameters, and their generation in the
//! language of the page.

use fake::Fake as _;
use fake::locales::{EN, FR_FR};
use fake::rand::RngExt;
use fake::rand::rngs::StdRng;
use laravel::str::Str;
use laravel::time::{Timestamp, ToSpan, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::cloning::anonymisation::column::{Category, ColumnInfo};
use crate::cloning::anonymisation::data;
use crate::cloning::copy::Value;

/// The language of the fake names, addresses and phone numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    Fr,
    #[default]
    En,
}

impl Locale {
    /// The language of the page: `fr` or `en`, English for any other.
    pub fn from_page(locale: Option<&str>) -> Self {
        match locale.map(|locale| locale.get(..2).unwrap_or(locale)) {
            Some("fr") => Self::Fr,
            _ => Self::En,
        }
    }
}

/// The gender of a first name, when the column asks for one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gender {
    Male,
    Female,
}

/// The methods of Faker that opendb offers, by their name in Faker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FakerMethod {
    Words,
    Sentence,
    Paragraph,
    Text,
    Slug,
    Name,
    FirstName,
    LastName,
    SafeEmail,
    UserName,
    PhoneNumber,
    E164PhoneNumber,
    City,
    Country,
    CountryCode,
    StreetAddress,
    Address,
    Postcode,
    BuildingNumber,
    State,
    Timezone,
    Company,
    JobTitle,
    Url,
    Ipv4,
    MacAddress,
    UserAgent,
    Uuid,
    Sha256,
    Regexify,
    Bothify,
    Numerify,
    CreditCardNumber,
    Iban,
    SwiftBicNumber,
    NumberBetween,
    RandomNumber,
    RandomFloat,
    Latitude,
    Longitude,
    Boolean,
    Date,
    Time,
    Year,
}

/// What a method gives, whatever its parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Text,
    Uuid,
    Integer,
    Decimal,
    Boolean,
    Date,
    Time,
    Year,
}

impl FakerMethod {
    fn output(self) -> Output {
        use FakerMethod::*;

        match self {
            Uuid => Output::Uuid,
            NumberBetween | RandomNumber => Output::Integer,
            RandomFloat | Latitude | Longitude => Output::Decimal,
            Boolean => Output::Boolean,
            Date => Output::Date,
            Time => Output::Time,
            Year => Output::Year,
            _ => Output::Text,
        }
    }

    /// Whether the column takes the values of the method: a text column takes them all, written as text.
    pub fn fits(self, category: Category) -> bool {
        let output = self.output();

        match category {
            Category::Text => true,
            Category::Uuid => output == Output::Uuid,
            Category::Integer => matches!(output, Output::Integer | Output::Boolean | Output::Year),
            Category::Decimal => matches!(output, Output::Integer | Output::Decimal | Output::Year),
            Category::Boolean => matches!(output, Output::Boolean | Output::Integer),
            Category::Date | Category::DateTime => output == Output::Date,
            Category::Time => output == Output::Time,
            Category::Json | Category::Binary | Category::Other => false,
        }
    }
}

/// A parameter of a method, as the page edits it.
#[derive(Clone, Debug, Serialize)]
pub struct Parameter {
    name: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    default: Json,
    nullable: bool,
    editable: bool,
    min: Option<f64>,
    max: Option<f64>,
    options: Option<Vec<&'static str>>,
}

impl Parameter {
    fn new(name: &'static str, kind: &'static str, default: Json) -> Self {
        Self {
            name,
            kind,
            default,
            nullable: false,
            editable: true,
            min: None,
            max: None,
            options: None,
        }
    }

    fn integer(name: &'static str, default: i64, min: Option<f64>, max: Option<f64>) -> Self {
        Self {
            min,
            max,
            ..Self::new(name, "integer", json!(default))
        }
    }

    fn float(name: &'static str, default: f64, min: Option<f64>, max: Option<f64>) -> Self {
        Self {
            min,
            max,
            ..Self::new(name, "float", json!(default))
        }
    }

    fn boolean(name: &'static str, default: bool) -> Self {
        Self::new(name, "boolean", json!(default))
    }

    fn string(name: &'static str, default: &str) -> Self {
        Self::new(name, "string", json!(default))
    }

    fn fixed(name: &'static str, default: &str) -> Self {
        Self {
            editable: false,
            ..Self::string(name, default)
        }
    }

    fn date(name: &'static str, default: &str) -> Self {
        Self::new(name, "date-expression", json!(default))
    }

    /// One of `options`, or none.
    fn choice(name: &'static str, options: &[&'static str]) -> Self {
        Self {
            nullable: true,
            options: Some(options.to_vec()),
            ..Self::new(name, "enum", Json::Null)
        }
    }
}

/// A method the page offers for a column, with its arguments by default.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MethodOption {
    pub faker_method: FakerMethod,
    pub faker_arguments: Vec<Json>,
    group: &'static str,
    parameters: Vec<Parameter>,
}

impl MethodOption {
    fn new(method: FakerMethod, group: &'static str, parameters: Vec<Parameter>) -> Self {
        let mut arguments: Vec<Json> = parameters.iter().map(|parameter| parameter.default.clone()).collect();

        while arguments.last().is_some_and(Json::is_null) {
            arguments.pop();
        }

        Self {
            faker_method: method,
            faker_arguments: arguments,
            group,
            parameters,
        }
    }
}

/// The methods the page offers for the column, the first one being its fallback.
pub fn catalog(info: &ColumnInfo) -> Vec<MethodOption> {
    use FakerMethod::*;

    let methods: Vec<FakerMethod> = match info.category() {
        Category::Text => {
            // The shortest column each method fits in, as Faker's values go.
            let fitting: &[(FakerMethod, u32)] = &[
                (Words, 45),
                (Sentence, 100),
                (Text, 5),
                (Paragraph, 500),
                (Name, 45),
                (FirstName, 20),
                (LastName, 15),
                (SafeEmail, 40),
                (UserName, 30),
                (PhoneNumber, 25),
                (City, 45),
                (State, 30),
                (Country, 55),
                (StreetAddress, 50),
                (Postcode, 12),
                (Company, 45),
                (JobTitle, 90),
                (Uuid, 36),
                (Slug, 100),
                (Regexify, 7),
                (Bothify, 7),
            ];
            let length = info.max_length();

            fitting
                .iter()
                .filter(|(_, shortest)| length.is_none_or(|length| length >= *shortest))
                .map(|(method, _)| *method)
                .collect()
        }
        Category::Uuid => vec![Uuid],
        Category::Integer => vec![NumberBetween, RandomNumber],
        Category::Decimal => vec![RandomFloat, NumberBetween],
        Category::Boolean => vec![Boolean, NumberBetween],
        Category::Date | Category::DateTime => vec![Date],
        Category::Time => vec![Time],
        Category::Json | Category::Binary | Category::Other => Vec::new(),
    };

    methods
        .into_iter()
        .map(|method| definition(method, Some(info)))
        .collect()
}

/// A method with its parameters, their bounds those of the column when it has some.
pub fn definition(method: FakerMethod, info: Option<&ColumnInfo>) -> MethodOption {
    use FakerMethod::*;

    let length = info.and_then(ColumnInfo::max_length).map(f64::from);
    let (low, high) = info.map_or((None, None), ColumnInfo::numeric_bounds);
    let clamp = |value: f64| {
        let value = low.map_or(value, |low| value.max(low));

        high.map_or(value, |high| value.min(high))
    };
    let date_only = info.is_none_or(|info| info.category() == Category::Date);

    match method {
        Words => MethodOption::new(method, "text", vec![Parameter::integer("nb", 3, Some(1.0), Some(20.0))]),
        Sentence | Slug => MethodOption::new(
            method,
            "text",
            vec![
                Parameter::integer("nbWords", 6, Some(1.0), Some(if method == Slug { 20.0 } else { 50.0 })),
                Parameter::boolean("variableNbWords", true),
            ],
        ),
        Paragraph => MethodOption::new(
            method,
            "text",
            vec![
                Parameter::integer("nbSentences", 3, Some(1.0), Some(20.0)),
                Parameter::boolean("variableNbSentences", true),
            ],
        ),
        Text => MethodOption::new(
            method,
            "text",
            vec![Parameter::integer(
                "maxNbChars",
                length.map_or(200.0, |length| length.min(200.0)) as i64,
                Some(5.0),
                length,
            )],
        ),
        Regexify => MethodOption::new(method, "code", vec![Parameter::string("regex", "[A-Z]{3}[0-9]{4}")]),
        Bothify => MethodOption::new(method, "code", vec![Parameter::string("pattern", "??-####")]),
        Numerify => MethodOption::new(method, "code", vec![Parameter::string("pattern", "###-####")]),
        NumberBetween => {
            let (low, high) = (low.map(f64::ceil), high.map(f64::floor));
            let boolean = info.is_some_and(|info| info.category() == Category::Boolean);

            MethodOption::new(
                method,
                if boolean { "boolean" } else { "number" },
                vec![
                    Parameter::integer("min", clamp(0.0) as i64, low, high),
                    Parameter::integer("max", clamp(if boolean { 1.0 } else { 100.0 }) as i64, low, high),
                ],
            )
        }
        RandomNumber => {
            let digits = high.map_or(9.0, |high| (high.log10().floor()).clamp(1.0, 9.0));

            MethodOption::new(
                method,
                "number",
                vec![Parameter::integer(
                    "nbDigits",
                    digits.min(6.0) as i64,
                    Some(1.0),
                    Some(digits),
                )],
            )
        }
        RandomFloat => {
            let scale = info
                .and_then(ColumnInfo::decimal_precision)
                .map(|(_, scale)| f64::from(scale));

            MethodOption::new(
                method,
                "number",
                vec![
                    Parameter::integer("nbMaxDecimals", scale.unwrap_or(2.0) as i64, Some(0.0), scale),
                    Parameter::float("min", clamp(0.0), low, high),
                    Parameter::float("max", clamp(1000.0), low, high),
                ],
            )
        }
        Boolean => MethodOption::new(
            method,
            "boolean",
            vec![Parameter::integer("chanceOfGettingTrue", 50, Some(0.0), Some(100.0))],
        ),
        Date => MethodOption::new(
            method,
            "date",
            vec![
                Parameter::fixed("format", if date_only { "Y-m-d" } else { "Y-m-d H:i:s" }),
                Parameter::date("max", "now"),
            ],
        ),
        Time => MethodOption::new(
            method,
            "date",
            vec![Parameter::fixed("format", "H:i:s"), Parameter::date("max", "now")],
        ),
        Year => MethodOption::new(method, "date", vec![Parameter::date("max", "now")]),
        Latitude => MethodOption::new(
            method,
            "address",
            vec![
                Parameter::float("min", -90.0, Some(-90.0), Some(90.0)),
                Parameter::float("max", 90.0, Some(-90.0), Some(90.0)),
            ],
        ),
        Longitude => MethodOption::new(
            method,
            "address",
            vec![
                Parameter::float("min", -180.0, Some(-180.0), Some(180.0)),
                Parameter::float("max", 180.0, Some(-180.0), Some(180.0)),
            ],
        ),
        Name | FirstName => MethodOption::new(method, "person", vec![Parameter::choice("gender", &["male", "female"])]),
        LastName => MethodOption::new(method, "person", Vec::new()),
        SafeEmail | UserName | PhoneNumber | E164PhoneNumber => MethodOption::new(method, "contact", Vec::new()),
        City | Country | CountryCode | StreetAddress | Address | Postcode | BuildingNumber | State | Timezone => {
            MethodOption::new(method, "address", Vec::new())
        }
        Company | JobTitle => MethodOption::new(method, "work", Vec::new()),
        Url | Ipv4 | MacAddress | UserAgent => MethodOption::new(method, "internet", Vec::new()),
        Uuid | Sha256 => MethodOption::new(method, "code", Vec::new()),
        CreditCardNumber | Iban | SwiftBicNumber => MethodOption::new(method, "payment", Vec::new()),
    }
}

/// Why the arguments of a method were refused: the parameter at fault.
#[derive(Debug)]
pub struct ArgumentError {
    pub parameter: &'static str,
}

fn refused(parameter: &'static str) -> ArgumentError {
    ArgumentError { parameter }
}

/// A method with its arguments read and checked, ready to give values.
#[derive(Debug)]
pub struct Fake {
    method: FakerMethod,
    arguments: Arguments,
}

#[derive(Debug)]
enum Arguments {
    None,
    Count { count: i64, variable: bool },
    MaxChars(usize),
    Pattern(String),
    Regex(Box<rand_regex::Regex>),
    Range { min: i64, max: i64 },
    Digits(u32),
    Float { decimals: i32, min: f64, max: f64 },
    Chance(f64),
    Moment { format: String, max: Timestamp },
    Year(i16),
    Gender(Option<Gender>),
}

/// The argument at `index`: the one sent, or the parameter's default when it is missing or null.
fn argument(arguments: &[Json], index: usize) -> Option<&Json> {
    arguments.get(index).filter(|value| !value.is_null())
}

fn integer(arguments: &[Json], index: usize, name: &'static str, default: i64) -> Result<i64, ArgumentError> {
    match argument(arguments, index) {
        None => Ok(default),
        Some(Json::Number(number)) => number
            .as_i64()
            .or_else(|| {
                number
                    .as_f64()
                    .filter(|value| value.fract() == 0.0)
                    .map(|value| value as i64)
            })
            .ok_or(refused(name)),
        Some(Json::String(text)) => text.trim().parse().map_err(|_| refused(name)),
        Some(_) => Err(refused(name)),
    }
}

fn float(arguments: &[Json], index: usize, name: &'static str, default: f64) -> Result<f64, ArgumentError> {
    match argument(arguments, index) {
        None => Ok(default),
        Some(Json::Number(number)) => number.as_f64().ok_or(refused(name)),
        Some(Json::String(text)) => text
            .trim()
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite())
            .ok_or(refused(name)),
        Some(_) => Err(refused(name)),
    }
}

fn boolean(arguments: &[Json], index: usize, name: &'static str, default: bool) -> Result<bool, ArgumentError> {
    match argument(arguments, index) {
        None => Ok(default),
        Some(Json::Bool(value)) => Ok(*value),
        Some(_) => Err(refused(name)),
    }
}

fn string<'a>(
    arguments: &'a [Json],
    index: usize,
    name: &'static str,
    default: &'a str,
) -> Result<&'a str, ArgumentError> {
    match argument(arguments, index) {
        None => Ok(default),
        Some(Json::String(text)) => Ok(text),
        Some(_) => Err(refused(name)),
    }
}

impl Fake {
    /// Read the arguments of the method for the column: those out of its bounds are refused.
    pub fn new(method: FakerMethod, arguments: &[Json], info: &ColumnInfo) -> Result<Self, ArgumentError> {
        use FakerMethod::*;

        let (low, high) = info.numeric_bounds();
        let within = |value: f64, name: &'static str| match low.is_none_or(|low| value >= low)
            && high.is_none_or(|high| value <= high)
        {
            true => Ok(value),
            false => Err(refused(name)),
        };
        let count = |name: &'static str, default: i64, most: i64| -> Result<i64, ArgumentError> {
            match integer(arguments, 0, name, default)? {
                count if (1..=most).contains(&count) => Ok(count),
                _ => Err(refused(name)),
            }
        };

        let parsed = match method {
            Words => Arguments::Count {
                count: count("nb", 3, 20)?,
                variable: false,
            },
            Sentence | Slug => Arguments::Count {
                count: count("nbWords", 6, 50)?,
                variable: boolean(arguments, 1, "variableNbWords", true)?,
            },
            Paragraph => Arguments::Count {
                count: count("nbSentences", 3, 20)?,
                variable: boolean(arguments, 1, "variableNbSentences", true)?,
            },
            Text => match integer(arguments, 0, "maxNbChars", 200)? {
                chars if chars >= 5 && info.max_length().is_none_or(|length| chars <= i64::from(length)) => {
                    Arguments::MaxChars(chars as usize)
                }
                _ => return Err(refused("maxNbChars")),
            },
            Regexify => {
                let pattern = string(arguments, 0, "regex", "[A-Z]{3}[0-9]{4}")?;
                // Without Unicode, \d and \w are ASCII, as in PHP; a pattern that needs Unicode keeps it.
                let regex = rand_regex::Regex::compile(&format!("(?-u:{pattern})"), 32)
                    .or_else(|_| rand_regex::Regex::compile(pattern, 32))
                    .map_err(|_| refused("regex"))?;

                Arguments::Regex(Box::new(regex))
            }
            Name | FirstName => Arguments::Gender(match string(arguments, 0, "gender", "")? {
                "" => None,
                "male" => Some(Gender::Male),
                "female" => Some(Gender::Female),
                _ => return Err(refused("gender")),
            }),
            Bothify => Arguments::Pattern(string(arguments, 0, "pattern", "??-####")?.to_owned()),
            Numerify => Arguments::Pattern(string(arguments, 0, "pattern", "###-####")?.to_owned()),
            NumberBetween => {
                let min = integer(arguments, 0, "min", 0)?;
                let max = integer(arguments, 1, "max", 2_147_483_647)?;

                within(min as f64, "min")?;
                within(max as f64, "max")?;

                match min <= max {
                    true => Arguments::Range { min, max },
                    false => return Err(refused("max")),
                }
            }
            RandomNumber => match integer(arguments, 0, "nbDigits", 6)? {
                digits
                    if (1..=15).contains(&digits) && within(10_f64.powi(digits as i32) - 1.0, "nbDigits").is_ok() =>
                {
                    Arguments::Digits(digits as u32)
                }
                _ => return Err(refused("nbDigits")),
            },
            RandomFloat | Latitude | Longitude => {
                let (default_min, default_max, decimals) = match method {
                    Latitude => (-90.0, 90.0, 6),
                    Longitude => (-180.0, 180.0, 6),
                    _ => (0.0, 1000.0, integer(arguments, 0, "nbMaxDecimals", 2)?),
                };
                let first = usize::from(method == RandomFloat);
                let min = within(float(arguments, first, "min", default_min)?, "min")?;
                let max = within(float(arguments, first + 1, "max", default_max)?, "max")?;
                let scale = info.decimal_precision().map(|(_, scale)| i64::from(scale));

                if !(0..=scale.unwrap_or(15)).contains(&decimals) {
                    return Err(refused("nbMaxDecimals"));
                }

                match min <= max {
                    true => Arguments::Float {
                        decimals: decimals as i32,
                        min,
                        max,
                    },
                    false => return Err(refused("max")),
                }
            }
            Boolean => match integer(arguments, 0, "chanceOfGettingTrue", 50)? {
                chance if (0..=100).contains(&chance) => Arguments::Chance(chance as f64 / 100.0),
                _ => return Err(refused("chanceOfGettingTrue")),
            },
            Date | Time => {
                let default = match (method, info.category()) {
                    (Time, _) => "H:i:s",
                    (_, Category::DateTime) => "Y-m-d H:i:s",
                    _ => "Y-m-d",
                };

                Arguments::Moment {
                    format: strftime(string(arguments, 0, "format", default)?),
                    max: moment(string(arguments, 1, "max", "now")?, laravel::now().timestamp())
                        .ok_or(refused("max"))?,
                }
            }
            Year => {
                let max =
                    moment(string(arguments, 0, "max", "now")?, laravel::now().timestamp()).ok_or(refused("max"))?;

                Arguments::Year(max.to_zoned_datetime(TimeZone::UTC).year())
            }
            _ => Arguments::None,
        };

        Ok(Self {
            method,
            arguments: parsed,
        })
    }

    /// How many distinct values it gives, when they are few enough to count. A text isn't counted: one that repeats a
    /// value of a unique index takes a number instead.
    pub fn distinct_values(&self) -> Option<u128> {
        use FakerMethod::*;

        match (self.method, &self.arguments) {
            (NumberBetween, Arguments::Range { min, max }) => {
                u128::try_from(i128::from(*max) - i128::from(*min) + 1).ok()
            }
            (RandomNumber, Arguments::Digits(digits)) => 10_u128.checked_pow(*digits),
            (RandomFloat | Latitude | Longitude, Arguments::Float { decimals, min, max }) => {
                let steps = ((max - min) * 10_f64.powi(*decimals)).floor();

                (steps.is_finite() && steps < 1e30).then(|| steps as u128 + 1)
            }
            (Boolean, _) => Some(2),
            (Year, Arguments::Year(max)) => u128::try_from(i32::from(*max) - i32::from(1970.min(*max)) + 1).ok(),
            _ => None,
        }
    }

    /// A new value.
    pub fn generate(&self, generator: &mut Generator) -> Value {
        use FakerMethod::*;

        let rng = &mut generator.rng;
        let locale = generator.locale;

        macro_rules! localized {
            ($faker:path) => {
                Value::Text(match locale {
                    Locale::Fr => $faker(FR_FR).fake_with_rng::<String, _>(rng),
                    Locale::En => $faker(EN).fake_with_rng::<String, _>(rng),
                })
            };
        }

        match (self.method, &self.arguments) {
            (Words, Arguments::Count { count, .. }) => Value::Text(words(rng, *count as usize).join(" ")),
            (Sentence, Arguments::Count { count, variable }) => {
                let count = vary(rng, *count, *variable);

                Value::Text(sentence(rng, count))
            }
            (Slug, Arguments::Count { count, variable }) => {
                let count = vary(rng, *count, *variable);

                Value::Text(words(rng, count).join("-").to_lowercase())
            }
            (Paragraph, Arguments::Count { count, variable }) => {
                let sentences: Vec<String> = (0..vary(rng, *count, *variable))
                    .map(|_| {
                        let length = vary(rng, 6, true);

                        sentence(rng, length)
                    })
                    .collect();

                Value::Text(sentences.join(" "))
            }
            (Text, Arguments::MaxChars(chars)) => Value::Text(text(rng, *chars)),
            (Name, Arguments::Gender(gender)) => {
                let first = first_name(rng, locale, *gender);

                Value::Text(format!("{first} {}", last_name(rng, locale)))
            }
            (FirstName, Arguments::Gender(gender)) => Value::Text(first_name(rng, locale, *gender)),
            (LastName, _) => Value::Text(last_name(rng, locale)),
            (SafeEmail, _) => {
                let user = user_name(rng, locale);

                Value::Text(format!("{user}@example.{}", pick(rng, &["com", "net", "org"])))
            }
            (UserName, _) => Value::Text(user_name(rng, locale)),
            (PhoneNumber, _) => localized!(fake::faker::phone_number::raw::PhoneNumber),
            (E164PhoneNumber, _) => Value::Text(match locale {
                Locale::Fr => format!("+33{}{}", rng.random_range(1..=9), digits(rng, 8)),
                Locale::En => format!("+1{}{}", rng.random_range(201..=989), digits(rng, 7)),
            }),
            (City, _) if locale == Locale::Fr => Value::Text(pick(rng, data::FRENCH_TOWNS).0.to_owned()),
            (City, _) => localized!(fake::faker::address::raw::CityName),
            (Country, _) => localized!(fake::faker::address::raw::CountryName),
            (CountryCode, _) => localized!(fake::faker::address::raw::CountryCode),
            (StreetAddress, _) => Value::Text(street_address(rng, locale)),
            (Address, _) => {
                let street = street_address(rng, locale);
                let (postcode, city): (String, String) = match locale {
                    Locale::Fr => {
                        let (city, postcode, _) = pick(rng, data::FRENCH_TOWNS);

                        (postcode.to_owned(), city.to_owned())
                    }
                    Locale::En => (
                        fake::faker::address::raw::PostCode(EN).fake_with_rng(rng),
                        fake::faker::address::raw::CityName(EN).fake_with_rng(rng),
                    ),
                };

                Value::Text(format!("{street}, {postcode} {city}"))
            }
            (Postcode, _) if locale == Locale::Fr => Value::Text(pick(rng, data::FRENCH_TOWNS).1.to_owned()),
            (Postcode, _) => localized!(fake::faker::address::raw::PostCode),
            (BuildingNumber, _) if locale == Locale::Fr => Value::Text(rng.random_range(1..=180).to_string()),
            (BuildingNumber, _) => localized!(fake::faker::address::raw::BuildingNumber),
            (State, _) if locale == Locale::Fr => Value::Text(pick(rng, data::FRENCH_REGIONS).to_owned()),
            (State, _) => localized!(fake::faker::address::raw::StateName),
            // fake knows only Paris in French: a time zone is the same name in every language.
            (Timezone, _) => Value::Text(fake::faker::address::raw::TimeZone(EN).fake_with_rng(rng)),
            (Company, _) if locale == Locale::Fr => {
                let name = last_name(rng, Locale::Fr);

                Value::Text(format!("{name} {}", pick(rng, data::FRENCH_COMPANY_FORMS)))
            }
            (Company, _) => localized!(fake::faker::company::raw::CompanyName),
            (JobTitle, _) if locale == Locale::Fr => Value::Text(pick(rng, data::FRENCH_JOBS).to_owned()),
            (JobTitle, _) => localized!(fake::faker::job::raw::Title),
            (Url, _) => {
                let domain: String = fake::faker::lorem::en::Word().fake_with_rng(rng);
                let suffix: String = fake::faker::internet::en::DomainSuffix().fake_with_rng(rng);

                Value::Text(format!("https://www.{domain}.{suffix}/"))
            }
            (Ipv4, _) => Value::Text(fake::faker::internet::en::IPv4().fake_with_rng(rng)),
            (MacAddress, _) => Value::Text(fake::faker::internet::en::MACAddress().fake_with_rng(rng)),
            (UserAgent, _) => Value::Text(fake::faker::internet::en::UserAgent().fake_with_rng(rng)),
            (Uuid, _) => {
                let mut bytes: [u8; 16] = rng.random();

                bytes[6] = (bytes[6] & 0x0f) | 0x40;
                bytes[8] = (bytes[8] & 0x3f) | 0x80;

                let hex = hex(&bytes);

                Value::Text(format!(
                    "{}-{}-{}-{}-{}",
                    &hex[..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..]
                ))
            }
            (Sha256, _) => {
                let bytes: [u8; 32] = rng.random();

                Value::Text(hex(&bytes))
            }
            (Regexify, Arguments::Regex(regex)) => Value::Text(rng.sample::<String, _>(regex.as_ref())),
            (Bothify, Arguments::Pattern(pattern)) => Value::Text(replace_placeholders(rng, pattern, true)),
            (Numerify, Arguments::Pattern(pattern)) => Value::Text(replace_placeholders(rng, pattern, false)),
            (CreditCardNumber, _) => Value::Text(fake::faker::creditcard::en::CreditCardNumber().fake_with_rng(rng)),
            (Iban, _) => Value::Text(iban(rng, locale)),
            (SwiftBicNumber, _) => Value::Text(fake::faker::finance::en::Bic().fake_with_rng(rng)),
            (NumberBetween, Arguments::Range { min, max }) => Value::Int(rng.random_range(*min..=*max)),
            (RandomNumber, Arguments::Digits(digits)) => Value::Int(rng.random_range(0..10_i64.pow(*digits))),
            (RandomFloat | Latitude | Longitude, Arguments::Float { decimals, min, max }) => {
                let value = if min == max {
                    *min
                } else {
                    rng.random_range(*min..=*max)
                };
                let factor = 10_f64.powi(*decimals);

                Value::Float(((value * factor).round() / factor).clamp(*min, *max))
            }
            (Boolean, Arguments::Chance(chance)) => Value::Bool(rng.random_bool(*chance)),
            (Date | Time, Arguments::Moment { format, max }) => {
                let latest = max.as_second();
                // Faker draws between 1970 and the maximum; a maximum before 1970 draws in the 50 years before it.
                let earliest = if latest > 0 { 0 } else { latest - 50 * 365 * 86_400 };
                let moment = Timestamp::from_second(rng.random_range(earliest..=latest)).unwrap_or(*max);

                Value::Text(moment.to_zoned_datetime(TimeZone::UTC).strftime(format).to_string())
            }
            (Year, Arguments::Year(max)) => Value::Int(i64::from(rng.random_range(1970.min(*max)..=*max))),
            _ => Value::Null,
        }
    }
}

/// The source of the fake values of a cloning.
pub struct Generator {
    rng: StdRng,
    locale: Locale,
}

impl Generator {
    pub fn new(locale: Locale) -> Self {
        Self {
            rng: fake::rand::make_rng(),
            locale,
        }
    }
}

/// About `count`, between 60 % and 140 % of it when `variable`, as Faker does.
fn vary(rng: &mut StdRng, count: i64, variable: bool) -> usize {
    match variable {
        true => ((count * rng.random_range(60..=140) / 100).max(1)) as usize,
        false => count.max(1) as usize,
    }
}

fn words(rng: &mut StdRng, count: usize) -> Vec<String> {
    (0..count)
        .map(|_| fake::faker::lorem::en::Word().fake_with_rng(rng))
        .collect()
}

fn sentence(rng: &mut StdRng, count: usize) -> String {
    let mut sentence = words(rng, count).join(" ");

    if let Some(first) = sentence.get(..1) {
        sentence.replace_range(..1, &first.to_uppercase());
    }

    sentence.push('.');
    sentence
}

/// A text of at most `chars` characters: sentences, or words when the text is too short for a sentence.
fn text(rng: &mut StdRng, chars: usize) -> String {
    let mut text = String::new();

    loop {
        let part = match chars < 25 {
            true => words(rng, 1).remove(0),
            false => {
                let length = vary(rng, 6, true);

                sentence(rng, length)
            }
        };
        let next = if text.is_empty() {
            part
        } else {
            format!("{text} {part}")
        };

        if next.chars().count() > chars {
            break;
        }

        text = next;
    }

    if text.is_empty() {
        text = words(rng, 1).remove(0).chars().take(chars).collect();
    }

    if chars < 25 && !text.is_empty() {
        text.push('.');
        text = text.chars().take(chars).collect();
    }

    text
}

fn digits(rng: &mut StdRng, count: usize) -> String {
    (0..count)
        .map(|_| char::from(b'0' + rng.random_range(0..10u8)))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `#` becomes a digit, `%` a digit other than 0; with letters, `?` becomes a letter and `*` a letter or a digit.
fn replace_placeholders(rng: &mut StdRng, pattern: &str, letters: bool) -> String {
    let letter = |rng: &mut StdRng| char::from(b'a' + rng.random_range(0..26u8));

    pattern
        .chars()
        .map(|character| match character {
            '#' => char::from(b'0' + rng.random_range(0..10u8)),
            '%' => char::from(b'1' + rng.random_range(0..9u8)),
            '?' if letters => letter(rng),
            '*' if letters => match rng.random_bool(0.5) {
                true => letter(rng),
                false => char::from(b'0' + rng.random_range(0..10u8)),
            },
            other => other,
        })
        .collect()
}

/// One of `values`.
fn pick<T: Copy>(rng: &mut StdRng, values: &[T]) -> T {
    values[rng.random_range(0..values.len())]
}

/// A first name of the gender, or of either.
fn first_name(rng: &mut StdRng, locale: Locale, gender: Option<Gender>) -> String {
    let names = match (locale, gender) {
        (Locale::Fr, Some(Gender::Male)) => data::FRENCH_MALE_FIRST_NAMES,
        (Locale::Fr, Some(Gender::Female)) => data::FRENCH_FEMALE_FIRST_NAMES,
        (Locale::En, Some(Gender::Male)) => data::ENGLISH_MALE_FIRST_NAMES,
        (Locale::En, Some(Gender::Female)) => data::ENGLISH_FEMALE_FIRST_NAMES,
        (Locale::Fr, None) => return fake::faker::name::raw::FirstName(FR_FR).fake_with_rng(rng),
        (Locale::En, None) => return fake::faker::name::raw::FirstName(EN).fake_with_rng(rng),
    };

    pick(rng, names).to_owned()
}

fn last_name(rng: &mut StdRng, locale: Locale) -> String {
    match locale {
        Locale::Fr => fake::faker::name::raw::LastName(FR_FR).fake_with_rng(rng),
        Locale::En => fake::faker::name::raw::LastName(EN).fake_with_rng(rng),
    }
}

/// A user name as Faker makes one, from a first and a last name, in lowercase letters without accents: an email
/// can't hold `hélène`.
fn user_name(rng: &mut StdRng, locale: Locale) -> String {
    let first = first_name(rng, locale, None);
    let last = last_name(rng, locale);
    let name = match rng.random_range(0..4) {
        0 => format!("{last}.{first}"),
        1 => format!("{first}.{last}"),
        2 => format!("{first}{}", rng.random_range(10..100)),
        _ => format!("{}{last}", char::from(b'a' + rng.random_range(0..26u8))),
    };

    name.ascii()
        .to_lowercase()
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '.')
        .collect()
}

fn street_address(rng: &mut StdRng, locale: Locale) -> String {
    let (number, street): (String, String) = match locale {
        Locale::Fr => (
            rng.random_range(1..=180).to_string(),
            format!(
                "{} {}",
                pick(rng, data::FRENCH_STREET_TYPES),
                pick(rng, data::FRENCH_STREET_NAMES)
            ),
        ),
        Locale::En => (
            fake::faker::address::raw::BuildingNumber(EN).fake_with_rng(rng),
            fake::faker::address::raw::StreetName(EN).fake_with_rng(rng),
        ),
    };

    format!("{number} {street}")
}

/// An IBAN whose check digits are right: French in French, British in English.
fn iban(rng: &mut StdRng, locale: Locale) -> String {
    let (country, account) = match locale {
        Locale::Fr => ("FR", digits(rng, 23)),
        Locale::En => {
            let bank: String = (0..4).map(|_| char::from(b'A' + rng.random_range(0..26u8))).collect();

            ("GB", format!("{bank}{}", digits(rng, 14)))
        }
    };
    // ISO 13616: the account, the country and 00, letters as numbers from A = 10, modulo 97.
    let remainder = format!("{account}{country}00")
        .chars()
        .fold(0_u32, |remainder, character| {
            let value = character.to_digit(36).unwrap_or(0);

            match value >= 10 {
                true => (remainder * 100 + value) % 97,
                false => (remainder * 10 + value) % 97,
            }
        });

    format!("{country}{:02}{account}", 98 - remainder)
}

/// A PHP date format as strftime writes it: `Y-m-d H:i:s` becomes `%Y-%m-%d %H:%M:%S`.
fn strftime(format: &str) -> String {
    let mut result = String::new();
    let mut characters = format.chars();

    while let Some(character) = characters.next() {
        match character {
            'Y' => result.push_str("%Y"),
            'y' => result.push_str("%y"),
            'm' => result.push_str("%m"),
            'd' => result.push_str("%d"),
            'H' => result.push_str("%H"),
            'i' => result.push_str("%M"),
            's' => result.push_str("%S"),
            '%' => result.push_str("%%"),
            '\\' => {
                if let Some(next) = characters.next() {
                    result.push(next);
                }
            }
            other => result.push(other),
        }
    }

    result
}

/// A moment written as PHP's `strtotime` reads the usual ones: `now`, `today`, `2020-01-31`, `-18 years`, `+5 days`.
pub fn moment(expression: &str, now: Timestamp) -> Option<Timestamp> {
    let expression = expression.trim().to_lowercase();

    if expression == "now" || expression == "today" {
        return Some(now);
    }

    if let Ok(date) = expression.parse::<laravel::time::civil::Date>() {
        return date
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }

    let (amount, unit) = expression.split_once(char::is_whitespace)?;
    let amount: i64 = amount.trim_start_matches('+').parse().ok()?;
    let span = match unit.trim().trim_end_matches('s') {
        "second" | "sec" => amount.seconds(),
        "minute" | "min" => amount.minutes(),
        "hour" => amount.hours(),
        "day" => amount.days(),
        "week" => amount.weeks(),
        "month" => amount.months(),
        "year" => amount.years(),
        _ => return None,
    };

    now.to_zoned_datetime(TimeZone::UTC)
        .checked_add(span)
        .ok()
        .map(|zoned| zoned.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_iban_has_right_check_digits() {
        let mut rng: StdRng = fake::rand::make_rng();

        for locale in [Locale::Fr, Locale::En] {
            let iban = iban(&mut rng, locale);
            let rearranged = format!("{}{}", &iban[4..], &iban[..4]);
            let remainder = rearranged.chars().fold(0_u32, |remainder, character| {
                let value = character.to_digit(36).unwrap();

                match value >= 10 {
                    true => (remainder * 100 + value) % 97,
                    false => (remainder * 10 + value) % 97,
                }
            });

            assert_eq!(remainder, 1, "{iban}");
        }
    }

    #[test]
    fn moments_are_read_as_strtotime_reads_them() {
        let now = Timestamp::now();
        let eighteen_years_ago = moment("-18 years", now).unwrap();

        assert!(eighteen_years_ago < now);
        assert_eq!(
            now.to_zoned_datetime(TimeZone::UTC).year() - eighteen_years_ago.to_zoned_datetime(TimeZone::UTC).year(),
            18
        );
        assert_eq!(
            moment("2020-01-31", now)
                .unwrap()
                .to_zoned_datetime(TimeZone::UTC)
                .date()
                .to_string(),
            "2020-01-31"
        );
        assert!(moment("+5 years", now).unwrap() > now);
        assert!(moment("someday", now).is_none());
    }

    fn values(method: FakerMethod, arguments: Arguments, locale: Locale) -> Vec<String> {
        let fake = Fake { method, arguments };
        let mut generator = Generator::new(locale);

        (0..200)
            .map(|_| match fake.generate(&mut generator) {
                Value::Text(text) => text,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn french_places_and_jobs_are_french() {
        let towns: Vec<&str> = data::FRENCH_TOWNS.iter().map(|(city, ..)| *city).collect();

        assert!(
            values(FakerMethod::City, Arguments::None, Locale::Fr)
                .iter()
                .all(|city| towns.contains(&city.as_str()))
        );
        assert!(
            values(FakerMethod::State, Arguments::None, Locale::Fr)
                .iter()
                .all(|region| data::FRENCH_REGIONS.contains(&region.as_str()))
        );
        assert!(
            values(FakerMethod::JobTitle, Arguments::None, Locale::Fr)
                .iter()
                .all(|job| data::FRENCH_JOBS.contains(&job.as_str()))
        );

        // The postcode of an address is that of its town.
        for address in values(FakerMethod::Address, Arguments::None, Locale::Fr) {
            let (_, place) = address.rsplit_once(", ").unwrap();
            let (postcode, city) = place.split_once(' ').unwrap();

            assert!(
                data::FRENCH_TOWNS
                    .iter()
                    .any(|town| town.0 == city && town.1 == postcode),
                "{address}"
            );
        }
    }

    #[test]
    fn a_user_name_and_an_email_are_plain_ascii() {
        let plain = |text: &str| {
            text.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || ".@".contains(character)
            })
        };

        for locale in [Locale::Fr, Locale::En] {
            assert!(
                values(FakerMethod::UserName, Arguments::None, locale)
                    .iter()
                    .all(|name| plain(name))
            );
            assert!(
                values(FakerMethod::SafeEmail, Arguments::None, locale)
                    .iter()
                    .all(|email| {
                        plain(email)
                            && email
                                .split_once('@')
                                .is_some_and(|(user, domain)| !user.is_empty() && domain.starts_with("example."))
                    })
            );
        }
    }

    #[test]
    fn a_first_name_has_the_gender_asked() {
        let female = values(
            FakerMethod::FirstName,
            Arguments::Gender(Some(Gender::Female)),
            Locale::Fr,
        );
        let male = values(FakerMethod::Name, Arguments::Gender(Some(Gender::Male)), Locale::En);

        assert!(
            female
                .iter()
                .all(|name| data::FRENCH_FEMALE_FIRST_NAMES.contains(&name.as_str()))
        );
        assert!(male.iter().all(|name| {
            name.split_once(' ')
                .is_some_and(|(first, _)| data::ENGLISH_MALE_FIRST_NAMES.contains(&first))
        }));
    }

    #[test]
    fn php_date_formats_become_strftime() {
        assert_eq!(strftime("Y-m-d H:i:s"), "%Y-%m-%d %H:%M:%S");
        assert_eq!(strftime("d/m/Y \\a\\t H%"), "%d/%m/%Y at %H%%");
    }
}
