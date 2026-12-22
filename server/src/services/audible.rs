//! The public catalogue of Audible: what a person can ask for.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Path, Query, State},
};
use reqwest::StatusCode;
use rusqlite::Connection;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::Semaphore;

use super::{Problem, Service, call, settings, settings::Access, short};
use crate::{
    Error, Result,
    app::App,
    metadata::{Metadata, Volume},
};

const SERVICE: Service = Service::Audible;
/// The country, and the end of the address. The first one is used until an
/// administrator chooses.
const REGIONS: [(&str, &str); 11] = [
    ("us", "com"),
    ("uk", "co.uk"),
    ("fr", "fr"),
    ("de", "de"),
    ("es", "es"),
    ("it", "it"),
    ("ca", "ca"),
    ("au", "com.au"),
    ("in", "in"),
    ("jp", "co.jp"),
    ("br", "com.br"),
];
/// They write the names of the languages in English.
const LANGUAGES: [(&str, &str); 24] = [
    ("english", "en"),
    ("french", "fr"),
    ("german", "de"),
    ("spanish", "es"),
    ("italian", "it"),
    ("portuguese", "pt"),
    ("dutch", "nl"),
    ("japanese", "ja"),
    ("danish", "da"),
    ("swedish", "sv"),
    ("norwegian", "no"),
    ("finnish", "fi"),
    ("polish", "pl"),
    ("russian", "ru"),
    ("czech", "cs"),
    ("hungarian", "hu"),
    ("turkish", "tr"),
    ("greek", "el"),
    ("hindi", "hi"),
    ("arabic", "ar"),
    ("hebrew", "he"),
    ("korean", "ko"),
    ("mandarin_chinese", "zh"),
    ("catalan", "ca"),
];
/// What we need to know of each book.
const PARTS: &str =
    "contributors,media,product_attrs,product_desc,product_extended_attrs,relationships,series";
const BOOKS_IN_A_PAGE: usize = 50;
const MAX_PAGE: usize = 10;
const MAX_QUERY: usize = 200;

const MAX_TITLE: usize = 500;
const MAX_NAME: usize = 200;
const MAX_NAMES: usize = 30;
const MAX_DESCRIPTION: usize = 5000;
const MAX_ADDRESS: usize = 500;

/// Answers that are kept, and for how long. The books of a page weigh about
/// 100 KiB.
const KEPT: usize = 40;
const KEPT_BYTES: usize = 512 * 1024;
const KEPT_FOR: Duration = Duration::from_secs(600);
/// Calls at the same time. The others wait.
const AT_ONCE: usize = 2;

/// The region of an administrator, or the first one.
pub(super) fn region(name: &str) -> (&'static str, &'static str) {
    REGIONS.into_iter().find(|region| region.0 == name).unwrap_or(REGIONS[0])
}

#[derive(Debug, Clone, Serialize)]
pub struct Book {
    /// `asin` is always there.
    #[serde(flatten)]
    pub metadata: Metadata,
    /// 0 when it is not known.
    pub duration_ms: i64,
    /// A day and no more, like "2024-03-21". It may be in the future.
    pub released: Option<String>,
    pub cover_url: Option<String>,
    /// The book of the library, if it is there already.
    pub item: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct Page {
    items: Vec<Book>,
    /// The number of the next page.
    next: Option<usize>,
}

/// The last answers, the oldest first.
pub(super) struct Catalogue {
    kept: Mutex<Vec<Kept>>,
    places: Semaphore,
}

struct Kept {
    question: String,
    since: Instant,
    bytes: usize,
    books: Arc<Vec<Book>>,
    is_last: bool,
}

impl Default for Catalogue {
    fn default() -> Self {
        Self { kept: Mutex::default(), places: Semaphore::new(AT_ONCE) }
    }
}

impl Catalogue {
    fn find(&self, question: &str) -> Option<(Arc<Vec<Book>>, bool)> {
        let mut all = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|kept| kept.since.elapsed() < KEPT_FOR);
        let kept = all.iter().find(|kept| kept.question == question)?;
        Some((Arc::clone(&kept.books), kept.is_last))
    }

    fn keep(&self, question: String, books: &Arc<Vec<Book>>, is_last: bool) {
        let bytes = serde_json::to_vec(&**books).map_or(usize::MAX, |json| json.len());
        if bytes > KEPT_BYTES / 2 {
            return;
        }
        let mut all = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let since = Instant::now();
        all.push(Kept { question, since, bytes, books: Arc::clone(books), is_last });
        while all.len() > KEPT || all.iter().map(|kept| kept.bytes).sum::<usize>() > KEPT_BYTES {
            all.remove(0);
        }
    }
}

/// As Audible writes it. Everything may be missing.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Product {
    asin: String,
    title: Option<String>,
    subtitle: Option<String>,
    authors: Option<Vec<Name>>,
    narrators: Option<Vec<Name>>,
    series: Option<Vec<Series>>,
    publisher_name: Option<String>,
    publisher_summary: Option<String>,
    merchandising_summary: Option<String>,
    language: Option<String>,
    release_date: Option<String>,
    issue_date: Option<String>,
    runtime_length_min: Option<i64>,
    product_images: Option<HashMap<String, String>>,
    content_delivery_type: Option<String>,
}

#[derive(Deserialize)]
struct Name {
    name: Option<String>,
}

#[derive(Deserialize)]
struct Series {
    title: Option<String>,
    sequence: Option<String>,
}

fn names(names: Option<Vec<Name>>) -> Vec<String> {
    let names = names.into_iter().flatten().filter_map(|name| name.name);
    let names = names.map(|name| short(&name, MAX_NAME)).filter(|name| !name.is_empty());
    names.take(MAX_NAMES).collect()
}

/// `None` for a podcast, an episode, or what is not a book.
fn read_product(product: Product) -> Option<Book> {
    let line = |text: Option<String>| short(&text.unwrap_or_default(), MAX_TITLE);
    let (asin, title) = (check_asin(&product.asin)?, line(product.title));
    let is_book =
        product.content_delivery_type.is_none_or(|kind| kind.to_lowercase().ends_with("partbook"));
    if title.is_empty() || !is_book {
        return None;
    }
    let volume = |series: Series| Volume {
        name: short(&series.title.unwrap_or_default(), MAX_NAME),
        number: short(&series.sequence.unwrap_or_default(), 20),
    };
    let series = product.series.into_iter().flatten().take(MAX_NAMES).map(volume);
    let released = product.release_date.or(product.issue_date).filter(|date| is_day(date));
    let summary = product.publisher_summary.or(product.merchandising_summary);
    let images = product.product_images.unwrap_or_default();
    let cover = images.get("500").or_else(|| images.values().next());
    let is_cover = |url: &&String| url.starts_with("https://") && url.len() <= MAX_ADDRESS;
    Some(Book {
        metadata: Metadata {
            title,
            subtitle: line(product.subtitle),
            authors: names(product.authors),
            narrators: names(product.narrators),
            series: series.filter(|volume| !volume.name.is_empty()).collect(),
            description: plain(&summary.unwrap_or_default()),
            publisher: line(product.publisher_name),
            year: released.as_ref().and_then(|date| date[..4].parse().ok()),
            language: language(&product.language.unwrap_or_default()),
            asin: Some(asin),
            ..Metadata::default()
        },
        duration_ms: product.runtime_length_min.unwrap_or(0).clamp(0, 100_000) * 60_000,
        released,
        cover_url: cover.filter(is_cover).cloned(),
        item: None,
    })
}

/// "french" becomes "fr". One that is not in the list stays as it is.
fn language(name: &str) -> String {
    let name = short(name, 40).to_lowercase();
    let known = LANGUAGES.iter().find(|language| language.0 == name);
    known.map_or(name, |language| language.1.to_owned())
}

fn is_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// The number of a book at Audible: "B" and nine others, or an ISBN.
fn check_asin(text: &str) -> Option<String> {
    let right = text.len() == 10 && text.bytes().all(|byte| byte.is_ascii_alphanumeric());
    right.then(|| text.to_ascii_uppercase())
}

/// Their descriptions are pages. Only the text is kept, with its paragraphs.
/// What comes out is not safe as HTML, and is never used as such.
fn plain(html: &str) -> String {
    let mut text = String::new();
    let mut rest = html;
    while let Some(at) = rest.find(['<', '&']) {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('<') {
            let end = rest.find('>').unwrap_or(rest.len() - 1);
            text.push_str(tag(&rest[1..=end]));
            rest = &rest[end + 1..];
        } else if let Some((letter, length)) = entity(rest) {
            text.push(letter);
            rest = &rest[length..];
        } else {
            text.push('&');
            rest = &rest[1..];
        }
    }
    text.push_str(rest);
    let lines = text.lines().map(|line| short(line, MAX_DESCRIPTION));
    let lines: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
    lines.join("\n").chars().take(MAX_DESCRIPTION).collect()
}

/// What a tag leaves in the text.
fn tag(inside: &str) -> &'static str {
    let name = inside.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next();
    let ends_a_line = ["br", "p", "div", "li", "ul", "ol", "h1", "h2", "h3", "h4"];
    let name = name.unwrap_or_default().to_ascii_lowercase();
    if ends_a_line.contains(&name.as_str()) { "\n" } else { "" }
}

/// The letter that "&amp;" stands for at the start of a text, and how much it
/// takes. `None` if the "&" is only itself.
fn entity(text: &str) -> Option<(char, usize)> {
    let end = text.bytes().take(12).position(|byte| byte == b';')?;
    let letter = match &text[1..end] {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" | "rsquo" | "lsquo" => '\'',
        "nbsp" => ' ',
        "hellip" => '…',
        "ndash" => '–',
        "mdash" => '—',
        "laquo" => '«',
        "raquo" => '»',
        other => {
            let number = other.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16),
                None => number.parse(),
            };
            char::from_u32(code.ok()?)?
        }
    };
    Some((letter, end + 1))
}

async fn get<T: DeserializeOwned>(
    app: &App,
    region: (&str, &str),
    path: &str,
    query: &[(&str, &str)],
) -> Result<T> {
    let _place = app.outside.0.catalogue.places.acquire().await;
    let fixed = app.outside.fixed();
    let site = fixed.audible.clone();
    let site = site.unwrap_or_else(|| format!("https://api.audible.{}", region.1));
    let request = app.outside.client()?.get(format!("{site}/1.0/catalog/products{path}"));
    let request = request.query(&[("response_groups", PARTS), ("image_sizes", "500")]);
    let answer = call(SERVICE, request.query(query), fixed.patience).await?;
    match answer.status {
        status if status.is_success() => answer.json(),
        StatusCode::NOT_FOUND => Err(Error::NotFound),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
            Err(Error::Outside(SERVICE, Problem::Busy))
        }
        _ => Err(Error::Outside(SERVICE, Problem::Failed)),
    }
}

async fn chosen_region(app: &App) -> Result<(&'static str, &'static str)> {
    Ok(region(&settings::region(app).await?))
}

/// One page of results, without what the library says, and whether it is the
/// last one.
async fn look(
    app: &App,
    region: (&'static str, &'static str),
    query: &str,
    page: usize,
) -> Result<(Arc<Vec<Book>>, bool)> {
    #[derive(Deserialize)]
    struct Found {
        #[serde(default)]
        products: Vec<Product>,
        total_results: Option<usize>,
    }
    let question = format!("{} {page} {}", region.0, query.to_lowercase());
    if let Some(kept) = app.outside.0.catalogue.find(&question) {
        return Ok(kept);
    }
    let query = [
        ("keywords", query),
        ("num_results", &BOOKS_IN_A_PAGE.to_string()),
        // Their first page is number 0.
        ("page", &(page - 1).to_string()),
        ("products_sort_by", "Relevance"),
    ];
    let found: Found = get(app, region, "", &query).await?;
    let is_last = page == MAX_PAGE || found.total_results.unwrap_or(0) <= page * BOOKS_IN_A_PAGE;
    let books = found.products.into_iter().take(BOOKS_IN_A_PAGE).filter_map(read_product);
    let books = Arc::new(books.collect());
    app.outside.0.catalogue.keep(question, &books, is_last);
    Ok((books, is_last))
}

/// A book by its number, in the region of the server.
pub async fn book(app: &App, asin: &str) -> Result<Book> {
    #[derive(Deserialize)]
    struct Found {
        product: Product,
    }
    let asin = check_asin(asin).ok_or(Error::NotFound)?;
    let region = chosen_region(app).await?;
    let question = format!("{} {asin}", region.0);
    let books = match app.outside.0.catalogue.find(&question) {
        Some((books, _)) => books,
        None => {
            let found: Found = get(app, region, &format!("/{asin}"), &[]).await?;
            // For a number that it does not know, it gives a book without a title.
            let book = read_product(found.product).ok_or(Error::NotFound)?;
            let books = Arc::new(vec![book]);
            app.outside.0.catalogue.keep(question, &books, true);
            books
        }
    };
    let books = mark(app, books.to_vec()).await?;
    books.into_iter().next().ok_or(Error::NotFound)
}

/// The books of the library that have one of these numbers.
pub fn in_library(connection: &Connection, asins: &[&str]) -> Result<HashMap<String, i64>> {
    let mut statement = connection.prepare_cached(IN_LIBRARY)?;
    let rows = statement
        .query_map([serde_json::to_string(asins)?], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub const IN_LIBRARY: &str = "select asin, min(id) from item
     where asin in (select value from json_each(?1)) and missing_at is null group by asin";

async fn mark(app: &App, mut books: Vec<Book>) -> Result<Vec<Book>> {
    app.db
        .read(move |connection| {
            let asins: Vec<_> =
                books.iter().filter_map(|book| book.metadata.asin.as_deref()).collect();
            let items = in_library(connection, &asins)?;
            for book in &mut books {
                let asin = book.metadata.asin.as_ref();
                book.item = asin.and_then(|asin| items.get(asin)).copied();
            }
            Ok(books)
        })
        .await
}

/// Answers if Audible does, in the region that is being tried.
pub(super) async fn test(app: &App, access: &Access) -> Result<String> {
    let query = [("keywords", "a"), ("num_results", "1")];
    let found: serde_json::Value = get(app, region(&access.region), "", &query).await?;
    match found["products"].is_array() {
        true => Ok(String::new()),
        false => Err(Error::Outside(SERVICE, Problem::OtherProgram)),
    }
}

#[derive(Deserialize)]
pub(super) struct Question {
    q: String,
    /// Two letters, or nothing for all of them.
    #[serde(default)]
    language: String,
    #[serde(default = "first_page")]
    page: usize,
}

const fn first_page() -> usize {
    1
}

pub(super) async fn search_page(
    State(app): State<App>,
    Query(question): Query<Question>,
) -> Result<Json<Page>> {
    let query = short(&question.q, MAX_QUERY + 1);
    if query.is_empty() || query.chars().count() > MAX_QUERY {
        return Err(Error::BadRequest("write what to look for, in 200 letters at most"));
    }
    if !(1..=MAX_PAGE).contains(&question.page) {
        return Err(Error::BadRequest("there is no such page"));
    }
    let region = chosen_region(&app).await?;
    let (books, is_last) = look(&app, region, &query, question.page).await?;
    let language = question.language.to_lowercase();
    let wanted = |book: &&Book| language.is_empty() || book.metadata.language == language;
    let books = books.iter().filter(wanted).cloned().collect();
    let items = mark(&app, books).await?;
    Ok(Json(Page { items, next: (!is_last).then_some(question.page + 1) }))
}

pub(super) async fn book_page(
    State(app): State<App>,
    Path(asin): Path<String>,
) -> Result<Json<Book>> {
    book(&app, &asin).await.map(Json)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_description_becomes_text() {
        for (html, text) in [
            ("", ""),
            ("One &amp; two", "One & two"),
            ("<p>A <b>great</b> book.</p><p>Read it&nbsp;!</p>", "A great book.\nRead it !"),
            ("<h4>One</h4>two<br/>three<BR>four", "One\ntwo\nthree\nfour"),
            ("L&#39;&#xE9;t&eacute; R&D; 3 < 4", "L'ét&eacute; R&D; 3"),
            ("<script>x</script>", "x"),
            ("&lt;script&gt;", "<script>"),
            ("a <unfinished", "a"),
            ("&#0;&#x110000;&", "&#x110000;&"),
        ] {
            assert_eq!(plain(html), text, "{html}");
        }
        assert_eq!(plain(&"é".repeat(MAX_DESCRIPTION * 2)).chars().count(), MAX_DESCRIPTION);
    }

    #[test]
    fn the_kept_answers_stay_small() {
        let catalogue = Catalogue::default();
        let book = |description: usize| {
            let product = Product {
                asin: "B000000000".to_owned(),
                title: Some("The Salt Road".to_owned()),
                ..Product::default()
            };
            let mut book = read_product(product).unwrap();
            book.metadata.description = "a".repeat(description);
            Arc::new(vec![book])
        };
        for at in 0..KEPT * 2 {
            catalogue.keep(at.to_string(), &book(10), true);
        }
        assert!(catalogue.find("0").is_none() && catalogue.find("79").is_some());
        assert_eq!(catalogue.kept.lock().unwrap().len(), KEPT);

        for at in 100..110 {
            catalogue.keep(at.to_string(), &book(KEPT_BYTES / 4), true);
        }
        assert!(catalogue.kept.lock().unwrap().len() <= 4 && catalogue.find("109").is_some());
        catalogue.keep("big".to_owned(), &book(KEPT_BYTES), true);
        assert!(catalogue.find("big").is_none() && catalogue.find("109").is_some());
    }
}
