//! Strings used outside the web UI (tray menu and tooltip).

pub struct Tr {
    pub open: &'static str,
    pub start: &'static str,
    pub stop: &'static str,
    pub copy_link: &'static str,
    pub quit: &'static str,
    pub off_air: &'static str,
    pub on_air: &'static str,
    pub listeners: fn(usize) -> String,
}

fn plural_slav(n: usize, one: &str, few: &str, many: &str) -> String {
    let (a, b) = (n % 10, n % 100);
    let w = if a == 1 && b != 11 {
        one
    } else if (2..=4).contains(&a) && !(12..=14).contains(&b) {
        few
    } else {
        many
    };
    format!("{n} {w}")
}

static UK: Tr = Tr {
    open: "Відкрити",
    start: "Почати ефір",
    stop: "Зупинити ефір",
    copy_link: "Копіювати посилання",
    quit: "Вийти",
    off_air: "не в ефірі",
    on_air: "в ефірі",
    listeners: |n| plural_slav(n, "слухач", "слухачі", "слухачів"),
};
static RU: Tr = Tr {
    open: "Открыть",
    start: "Начать эфир",
    stop: "Остановить эфир",
    copy_link: "Копировать ссылку",
    quit: "Выйти",
    off_air: "не в эфире",
    on_air: "в эфире",
    listeners: |n| plural_slav(n, "слушатель", "слушателя", "слушателей"),
};
static EN: Tr = Tr {
    open: "Open",
    start: "Go on air",
    stop: "Stop streaming",
    copy_link: "Copy link",
    quit: "Quit",
    off_air: "off air",
    on_air: "on air",
    listeners: |n| if n == 1 { "1 listener".into() } else { format!("{n} listeners") },
};

pub fn get(lang: &str) -> &'static Tr {
    match lang {
        "uk" => &UK,
        "ru" => &RU,
        _ => &EN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plurals() {
        assert_eq!((get("ru").listeners)(1), "1 слушатель");
        assert_eq!((get("ru").listeners)(3), "3 слушателя");
        assert_eq!((get("ru").listeners)(11), "11 слушателей");
        assert_eq!((get("uk").listeners)(22), "22 слухачі");
        assert_eq!((get("en").listeners)(1), "1 listener");
    }
}
