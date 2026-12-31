use std::io::Read;
use std::sync::LazyLock;

static WORDS: LazyLock<String> = LazyLock::new(|| {
    let mut words = String::new();
    flate2::read::GzDecoder::new(&include_bytes!("english.txt.gz")[..])
        .read_to_string(&mut words)
        .expect("the packed word list opens");
    words
});

static SORTED: LazyLock<Vec<&str>> = LazyLock::new(|| WORDS.lines().collect());

pub fn knows(word: &str) -> bool {
    SORTED.binary_search(&word).is_ok()
}

pub fn everyones_name(word: &str) -> bool {
    word.starts_with(char::is_uppercase) && knows(word)
}

pub fn mostly<'a>(words: impl Iterator<Item = &'a str>) -> bool {
    let (mut all, mut known) = (0, 0);
    for word in words {
        all += 1;
        known += usize::from(word.len() < 2 || knows(word));
    }
    known * 2 >= all
}
