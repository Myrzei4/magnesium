use std::{collections::HashMap, fmt::Display, sync::LazyLock};

pub const LANGS: [(&str, &str); 5] = [("ru", "Русский"), ("en", "English"), ("uk", "Українська"), ("be", "Беларуская"), ("pl", "Polski")];

#[cfg(test)]
thread_local!(static NOW: std::sync::atomic::AtomicUsize = const { std::sync::atomic::AtomicUsize::new(0) });
#[cfg(not(test))]
static NOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn with<T>(f: impl FnOnce(&std::sync::atomic::AtomicUsize) -> T) -> T {
    NOW.with(f)
}
#[cfg(not(test))]
fn with<T>(f: impl FnOnce(&std::sync::atomic::AtomicUsize) -> T) -> T {
    f(&NOW)
}

pub fn now() -> usize {
    with(|n| n.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set(lang: usize) {
    with(|n| n.store(lang.min(LANGS.len() - 1), std::sync::atomic::Ordering::Relaxed));
}

pub fn english() -> bool {
    now() == 1
}

fn row(text: &str) -> Option<&'static [&'static str; LANGS.len()]> {
    static TABLE: LazyLock<HashMap<&str, &[&str; LANGS.len()]>> = LazyLock::new(|| WORDS.iter().map(|row| (row[0], row)).collect());
    TABLE.get(text).copied()
}

pub fn tr(text: &str) -> &str {
    if now() == 0 { text } else { row(text).map_or(text, |row| row[now()]) }
}

pub fn all(text: &str) -> impl Iterator<Item = &'static str> {
    row(text).into_iter().flatten().copied()
}

macro_rules! tf {
    ($text:literal $(, $value:expr)* $(,)?) => { $crate::lang::fill($text, &[$(&$value as &dyn std::fmt::Display),*]) };
}
pub(crate) use tf;

pub fn fill(text: &str, values: &[&dyn Display]) -> String {
    let mut parts = tr(text).split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for (part, value) in parts.zip(values) {
        out += &value.to_string();
        out += part;
    }
    out
}

const WORDS: &[[&str; LANGS.len()]] = &[
    ["по имени", "by name", "за назвою", "па назве", "według nazwy"],
    ["сначала старые", "oldest first", "спочатку старі", "спачатку старыя", "najpierw najstarsze"],
    ["сначала новые", "newest first", "спочатку нові", "спачатку новыя", "najpierw najnowsze"],
    ["починка прервалась из-за ошибки в программе", "the repair stopped because of a program error", "відновлення перервалося через помилку в програмі", "аднаўленне перапынілася праз памылку ў праграме", "naprawa przerwana z powodu błędu programu"],
    ["Проверено JPEG: {}", "JPEG files checked: {}", "Перевірено JPEG: {}", "Праверана JPEG: {}", "Sprawdzone pliki JPEG: {}"],
    [" из {}, остановлено", " of {}, stopped", " із {}, зупинено", " з {}, спынена", " z {}, zatrzymano"],
    [", новых повреждений не найдено", ", no new damage found", ", нових пошкоджень не знайдено", ", новых пашкоджанняў не знойдзена", ", nie znaleziono nowych uszkodzeń"],
    [", исправлено: {}", ", repaired: {}", ", виправлено: {}", ", выпраўлена: {}", ", naprawiono: {}"],
    [", исправлено: {}, не удалось: {}", ", repaired: {}, failed: {}", ", виправлено: {}, не вдалося: {}", ", выпраўлена: {}, не ўдалося: {}", ", naprawiono: {}, nie udało się: {}"],
    ["\n…и ещё {}", "\n…and {} more", "\n…і ще {}", "\n…і яшчэ {}", "\n…i jeszcze {}"],
    ["Звёздочка не сохранена: {}", "Star not saved: {}", "Зірочку не збережено: {}", "Зорачка не захавана: {}", "Nie zapisano gwiazdki: {}"],
    ["Поворот не сохранён: {}", "Rotation not saved: {}", "Поворот не збережено: {}", "Паварот не захаваны: {}", "Nie zapisano obrotu: {}"],
    ["Пауза. Пробел: дальше, Esc: выход", "Paused. Space: resume, Esc: exit", "Пауза. Пробіл: далі, Esc: вихід", "Паўза. Прабел: далей, Esc: выхад", "Pauza. Spacja: dalej, Esc: wyjście"],
    ["Пробел: пауза, стрелки: листать, Esc или щелчок: выход", "Space: pause, arrows: browse, Esc or click: exit", "Пробіл: пауза, стрілки: гортати, Esc або клацання: вихід", "Прабел: паўза, стрэлкі: гартаць, Esc або пстрычка: выхад", "Spacja: pauza, strzałki: przeglądanie, Esc lub kliknięcie: wyjście"],
    ["Файл скопирован, вставьте его через Ctrl+V", "File copied, paste it with Ctrl+V", "Файл скопійовано, вставте його через Ctrl+V", "Файл скапіяваны, устаўце яго праз Ctrl+V", "Plik skopiowany, wklej go przez Ctrl+V"],
    ["Не скопировано: {}", "Not copied: {}", "Не скопійовано: {}", "Не скапіявана: {}", "Nie skopiowano: {}"],
    ["Проводник не открылся: {}", "Explorer did not open: {}", "Провідник не відкрився: {}", "Праваднік не адкрыўся: {}", "Eksplorator się nie otworzył: {}"],
    ["Удалить в корзину?", "Move to Recycle Bin?", "Видалити в кошик?", "Выдаліць у сметніцу?", "Przenieść do Kosza?"],
    ["В корзину", "Move to bin", "У кошик", "У сметніцу", "Do Kosza"],
    ["Отмена", "Cancel", "Скасувати", "Скасаваць", "Anuluj"],
    ["В корзине: {}", "Moved to Recycle Bin: {}", "У кошику: {}", "У сметніцы: {}", "W Koszu: {}"],
    ["{} не удалён: {}", "{} not deleted: {}", "{} не видалено: {}", "{} не выдалены: {}", "Nie usunięto {}: {}"],
    ["Выбрать другую папку", "Choose another folder", "Вибрати іншу папку", "Выбраць іншую папку", "Wybierz inny folder"],
    ["Отменить поиск", "Clear search", "Скасувати пошук", "Скасаваць пошук", "Wyczyść wyszukiwanie"],
    ["Поиск", "Search", "Пошук", "Пошук", "Szukaj"],
    ["Ctrl+F. По именам файлов и папок, меткам и дате съёмки:\n2019, июль 2019, 3 июля, 03.07.2019\n2018–2020, июнь–август 2019, с 3 по 15 июля", "Ctrl+F. By file and folder names, tags and date taken:\n2019, July 2019, July 3, 2019-07-03\n2018–2020, June–August 2019, from 3 to 15 July", "Ctrl+F. За назвами файлів і папок, мітками та датою зйомки:\n2019, липень 2019, 3 липня, 03.07.2019\n2018–2020, червень–серпень 2019, з 3 по 15 липня", "Ctrl+F. Па назвах файлаў і папак, метках і даце здымкі:\n2019, ліпень 2019, 3 ліпеня, 03.07.2019\n2018–2020, чэрвень–жнівень 2019, з 3 па 15 ліпеня", "Ctrl+F. Według nazw plików i folderów, tagów oraz daty wykonania:\n2019, lipiec 2019, 3 lipca, 03.07.2019\n2018–2020, czerwiec–sierpień 2019, od 3 do 15 lipca"],
    ["Слайд-шоу", "Slideshow", "Слайд-шоу", "Слайд-шоу", "Pokaz slajdów"],
    ["С выбранного фото, Ctrl+4", "From the selected photo, Ctrl+4", "Від вибраного фото, Ctrl+4", "Ад выбранага фота, Ctrl+4", "Od wybranego zdjęcia, Ctrl+4"],
    [" с", " s", " с", " с", " s"],
    ["Сколько секунд показывать фото. Потяните или щёлкните, чтобы ввести", "Seconds per photo. Drag, or click to type", "Скільки секунд показувати фото. Потягніть або клацніть, щоб ввести", "Колькі секунд паказваць фота. Пацягніце або пстрыкніце, каб увесці", "Ile sekund pokazywać zdjęcie. Przeciągnij lub kliknij, aby wpisać"],
    ["Все фото из всех папок по месяцам", "All photos from all folders by month", "Усі фото з усіх папок за місяцями", "Усе фота з усіх папак па месяцах", "Wszystkie zdjęcia ze wszystkich folderów według miesięcy"],
    ["Со звёздочкой", "Starred", "Із зірочкою", "З зорачкай", "Z gwiazdką"],
    ["Папки", "Folders", "Папки", "Папкі", "Foldery"],
    ["Найти и починить повреждённые", "Find and repair damaged", "Знайти й відновити пошкоджені", "Знайсці і аднавіць пашкоджаныя", "Znajdź i napraw uszkodzone"],
    ["Звёздочка", "Star", "Зірочка", "Зорачка", "Gwiazdka"],
    ["Не читается", "Unreadable", "Не читається", "Не чытаецца", "Nie można odczytać"],
    ["Дата ещё не прочитана", "Date not read yet", "Дату ще не прочитано", "Дата яшчэ не прачытана", "Data jeszcze nieodczytana"],
    ["Шкала лет", "Year scale", "Шкала років", "Шкала гадоў", "Oś lat"],
    ["{} фото", "{} photos", "{} фото", "{} фота", "Zdjęcia: {}"],
    ["Снято", "Taken", "Знято", "Знята", "Wykonano"],
    ["Файл изменён, даты съёмки нет", "File modified, no date taken", "Файл змінено, дати зйомки немає", "Файл зменены, даты здымкі няма", "Plik zmieniony, brak daty wykonania"],
    ["Папка", "Folder", "Папка", "Папка", "Folder"],
    ["Сведения", "Details", "Відомості", "Звесткі", "Szczegóły"],
    ["Закрыть сведения", "Close details", "Закрити відомості", "Закрыць звесткі", "Zamknij szczegóły"],
    ["  загрузка…", "  loading…", "  завантаження…", "  загрузка…", "  wczytywanie…"],
    ["Не удалось открыть файл", "Could not open the file", "Не вдалося відкрити файл", "Не ўдалося адкрыць файл", "Nie udało się otworzyć pliku"],
    ["Загрузка…", "Loading…", "Завантаження…", "Загрузка…", "Wczytywanie…"],
    ["копия не создана: {}", "copy not created: {}", "копію не створено: {}", "копія не створана: {}", "nie utworzono kopii: {}"],
    ["копия не записана: {}", "copy not written: {}", "копію не записано: {}", "копія не запісана: {}", "nie zapisano kopii: {}"],
    ["слишком много копий рядом", "too many copies in this folder", "забагато копій поруч", "занадта шмат копій побач", "zbyt wiele kopii w tym folderze"],
    ["починено", "repaired", "відновлено", "адноўлена", "naprawione"],
    ["Копия уже есть.", "A copy already exists.", "Копія вже є.", "Копія ўжо ёсць.", "Kopia już istnieje."],
    ["файл в облаке и не скачан, не проверен", "the file is in the cloud and not downloaded, so not checked", "файл у хмарі й не завантажений, не перевірено", "файл у воблаку і не спампаваны, не правераны", "plik jest w chmurze i nie został pobrany, nie sprawdzono"],
    [", заголовок с другого фото, цвета могут отличаться", ", header taken from another photo, colors may differ", ", заголовок з іншого фото, кольори можуть відрізнятися", ", загаловак з іншага фота, колеры могуць адрознівацца", ", nagłówek z innego zdjęcia, kolory mogą się różnić"],
    [", мелких деталей {}%", ", fine detail {}%", ", дрібних деталей {}%", ", дробных дэталей {}%", ", drobnych szczegółów {}%"],
    ["Сохранено «{}»: уцелело примерно {}% снимка{}{}", "Saved “{}”: about {}% of the photo survived{}{}", "Збережено «{}»: уціліло приблизно {}% знімка{}{}", "Захавана «{}»: ацалела прыкладна {}% здымка{}{}", "Zapisano „{}”: ocalało około {}% zdjęcia{}{}"],
    ["{} из {}", "{} of {}", "{} із {}", "{} з {}", "{} z {}"],
    ["К папке", "Back to folder", "До папки", "Да папкі", "Do folderu"],
    ["Повернуть влево", "Rotate left", "Повернути ліворуч", "Павярнуць улева", "Obróć w lewo"],
    ["Повернуть вправо", "Rotate right", "Повернути праворуч", "Павярнуць управа", "Obróć w prawo"],
    ["Рисовать", "Draw", "Малювати", "Маляваць", "Rysuj"],
    ["D. Кисть, фигуры, текст", "D. Brush, shapes, text", "D. Пензель, фігури, текст", "D. Пэндзаль, фігуры, тэкст", "D. Pędzel, kształty, tekst"],
    ["Копировать", "Copy", "Копіювати", "Капіяваць", "Kopiuj"],
    ["Ctrl+C. Файл можно вставить в папку, письмо или чат", "Ctrl+C. Paste the file into a folder, email or chat", "Ctrl+C. Файл можна вставити в папку, лист або чат", "Ctrl+C. Файл можна ўставіць у папку, ліст або чат", "Ctrl+C. Plik można wkleić do folderu, wiadomości lub czatu"],
    ["Показать в проводнике", "Show in Explorer", "Показати в провіднику", "Паказаць у правадніку", "Pokaż w Eksploratorze"],
    ["Сведения о снимке", "Photo details", "Відомості про знімок", "Звесткі пра здымак", "Szczegóły zdjęcia"],
    ["Удалить в корзину", "Move to Recycle Bin", "Видалити в кошик", "Выдаліць у сметніцу", "Przenieś do Kosza"],
    ["Проверяю папку: {} из {}, исправлено: {}", "Checking folder: {} of {}, repaired: {}", "Перевіряю папку: {} із {}, виправлено: {}", "Правяраю папку: {} з {}, выпраўлена: {}", "Sprawdzanie folderu: {} z {}, naprawiono: {}"],
    ["Стоп", "Stop", "Стоп", "Стоп", "Stop"],
    ["Чиню…", "Repairing…", "Відновлюю…", "Аднаўляю…", "Naprawianie…"],
    ["Файл повреждён. Сохранить рядом исправленную копию, оригинал не меняется", "This file is damaged. Save a repaired copy next to it, the original stays as is", "Файл пошкоджено. Зберегти поруч виправлену копію, оригінал не змінюється", "Файл пашкоджаны. Захаваць побач выпраўленую копію, арыгінал не мяняецца", "Plik jest uszkodzony. Zapisz obok naprawioną kopię, oryginał się nie zmieni"],
    ["Починить", "Repair", "Відновити", "Аднавіць", "Napraw"],
    ["Размер миниатюр", "Thumbnail size", "Розмір мініатюр", "Памер мініяцюр", "Rozmiar miniatur"],
    ["Читаю сведения о фото, осталось: {}", "Reading photo details, left: {}", "Читаю відомості про фото, залишилося: {}", "Чытаю звесткі пра фота, засталося: {}", "Odczytywanie danych zdjęć, pozostało: {}"],
    ["Ищу фото, папок: {}", "Looking for photos, folders: {}", "Шукаю фото, папок: {}", "Шукаю фота, папак: {}", "Szukanie zdjęć, foldery: {}"],
    ["Ищу фотографии…", "Looking for photos…", "Шукаю фотографії…", "Шукаю фатаграфіі…", "Szukanie zdjęć…"],
    ["Читаю даты съёмки…", "Reading dates taken…", "Читаю дати зйомки…", "Чытаю даты здымкі…", "Odczytywanie dat wykonania…"],
    ["Ничего не найдено. Поиск идёт по именам файлов и папок, меткам и дате съёмки.", "Nothing found. Search covers file and folder names, tags and the date taken.", "Нічого не знайдено. Пошук іде за назвами файлів і папок, мітками та датою зйомки.", "Нічога не знойдзена. Пошук ідзе па назвах файлаў і папак, метках і даце здымкі.", "Nic nie znaleziono. Wyszukiwanie obejmuje nazwy plików i folderów, tagi oraz datę wykonania."],
    ["Пока нет фото со звёздочкой. Выберите фото и нажмите пробел.", "No starred photos yet. Select a photo and press Space.", "Поки немає фото із зірочкою. Виберіть фото й натисніть пробіл.", "Пакуль няма фота з зорачкай. Выберыце фота і націсніце прабел.", "Nie ma jeszcze zdjęć z gwiazdką. Wybierz zdjęcie i naciśnij spację."],
    ["Здесь нет фотографий. Выберите другую папку.", "No photos here. Choose another folder.", "Тут немає фотографій. Виберіть іншу папку.", "Тут няма фатаграфій. Выберыце іншую папку.", "Nie ma tu zdjęć. Wybierz inny folder."],
    ["Настройки", "Settings", "Налаштування", "Налады", "Ustawienia"],
    ["Язык", "Language", "Мова", "Мова", "Język"],
    ["Продвинутое редактирование", "Advanced editing", "Розширене редагування", "Пашыранае рэдагаванне", "Zaawansowana edycja"],
    ["Слои, непрозрачность и файлы .ora для Krita. Когда выключено, рисование простое, как в Paint", "Layers, opacity and .ora files for Krita. When off, drawing is simple, like in Paint", "Шари, непрозорість і файли .ora для Krita. Коли вимкнено, малювання просте, як у Paint", "Слаі, непразрыстасць і файлы .ora для Krita. Калі выключана, маляванне простае, як у Paint", "Warstwy, krycie i pliki .ora dla programu Krita. Po wyłączeniu rysowanie jest proste, jak w programie Paint"],
    ["Закрыть", "Close", "Закрити", "Закрыць", "Zamknij"],
    ["Открывать фото двойным щелчком", "Open photos with a double-click", "Відкривати фото подвійним клацанням", "Адкрываць фота падвойнай пстрычкай", "Otwieraj zdjęcia dwukrotnym kliknięciem"],
    ["Установить Viewer: ярлыки на рабочем столе и в меню «Пуск», «Открыть с помощью» в Проводнике", "Install Viewer: shortcuts on the desktop and in the Start menu, “Open with” in Explorer", "Установити Viewer: ярлики на робочому столі та в меню «Пуск», «Відкрити за допомогою» у Провіднику", "Усталяваць Viewer: ярлыкі на працоўным стале і ў меню «Пуск», «Адкрыць з дапамогай» у Правадніку", "Zainstaluj Viewer: skróty na pulpicie i w menu Start, „Otwórz za pomocą” w Eksploratorze"],
    ["Установить", "Install", "Установити", "Усталяваць", "Zainstaluj"],
    ["Установлена другая версия Viewer", "A different version of Viewer is installed", "Установлено іншу версію Viewer", "Усталявана іншая версія Viewer", "Zainstalowana jest inna wersja programu Viewer"],
    ["Обновить", "Update", "Оновити", "Абнавіць", "Zaktualizuj"],
    ["Viewer установлен. Осталось выбрать его для .jpg и других фото в параметрах Windows", "Viewer is installed. Now choose it for .jpg and other photos in Windows Settings", "Viewer установлено. Залишилося вибрати його для .jpg та інших фото в параметрах Windows", "Viewer усталяваны. Засталося выбраць яго для .jpg і іншых фота ў параметрах Windows", "Viewer jest zainstalowany. Teraz wybierz go dla .jpg i innych zdjęć w Ustawieniach Windows"],
    ["Не установлено: {}", "Not installed: {}", "Не установлено: {}", "Не ўсталявана: {}", "Nie zainstalowano: {}"],
    ["Просмотр фотографий", "Photo viewer", "Перегляд фотографій", "Прагляд фатаграфій", "Przeglądarka zdjęć"],
    ["Viewer удалён. Фото, звёздочки и настройки остались на месте.", "Viewer has been removed. Photos, stars and settings are still in place.", "Viewer видалено. Фото, зірочки й налаштування залишилися на місці.", "Viewer выдалены. Фота, зорачкі і налады засталіся на месцы.", "Usunięto Viewer. Zdjęcia, gwiazdki i ustawienia pozostały na miejscu."],
    ["Viewer удалён не полностью: {}", "Viewer was not removed completely: {}", "Viewer видалено не повністю: {}", "Viewer выдалены не цалкам: {}", "Nie usunięto całkowicie programu Viewer: {}"],
    ["Изменить", "Change", "Змінити", "Змяніць", "Zmień"],
    ["Останется только изменённое фото, прежний файл уйдёт в корзину", "Only the edited photo stays, the previous file goes to the Recycle Bin", "Залишиться тільки змінене фото, попередній файл піде в кошик", "Застанецца толькі змененае фота, ранейшы файл пойдзе ў сметніцу", "Zostanie tylko zmienione zdjęcie, poprzedni plik trafi do Kosza"],
    ["Выделение", "Select", "Виділення", "Вылучэнне", "Zaznaczanie"],
    ["S. Выделите и тяните: перенести, с Ctrl копировать. Ctrl+C, Ctrl+X, Ctrl+V, Delete", "S. Select, then drag to move, with Ctrl to copy. Ctrl+C, Ctrl+X, Ctrl+V, Delete", "S. Виділіть і тягніть: перенести, з Ctrl копіювати. Ctrl+C, Ctrl+X, Ctrl+V, Delete", "S. Вылучыце і цягніце: перанесці, з Ctrl капіяваць. Ctrl+C, Ctrl+X, Ctrl+V, Delete", "S. Zaznacz i przeciągnij, aby przenieść, z Ctrl skopiować. Ctrl+C, Ctrl+X, Ctrl+V, Delete"],
    ["Кисть", "Brush", "Пензель", "Пэндзаль", "Pędzel"],
    ["Ластик", "Eraser", "Гумка", "Гумка", "Gumka"],
    ["E. Стирает нарисованное, фото не трогает", "E. Erases the drawing, not the photo", "E. Стирає намальоване, фото не чіпає", "E. Сцірае намаляванае, фота не чапае", "E. Wymazuje rysunek, nie rusza zdjęcia"],
    ["Заливка", "Fill", "Заливка", "Заліўка", "Wypełnienie"],
    ["G. Закрашивает место одного цвета, ползунок решает, насколько похожего", "G. Fills an area of one color, the slider sets how similar", "G. Зафарбовує місце одного кольору, повзунок вирішує, наскільки схожого", "G. Зафарбоўвае месца аднаго колеру, паўзунок вырашае, наколькі падобнага", "G. Wypełnia obszar jednego koloru, suwak określa, jak podobnego"],
    ["Пипетка", "Color picker", "Піпетка", "Піпетка", "Pipeta"],
    ["I. Берёт цвет с фото", "I. Picks a color from the photo", "I. Бере колір із фото", "I. Бярэ колер з фота", "I. Pobiera kolor ze zdjęcia"],
    ["Линия", "Line", "Лінія", "Лінія", "Linia"],
    ["L. С Shift ровно под 45°", "L. Hold Shift for 45° steps", "L. З Shift рівно під 45°", "L. З Shift роўна пад 45°", "L. Z Shift dokładnie co 45°"],
    ["Стрелка", "Arrow", "Стрілка", "Стрэлка", "Strzałka"],
    ["A. С Shift ровно под 45°", "A. Hold Shift for 45° steps", "A. З Shift рівно під 45°", "A. З Shift роўна пад 45°", "A. Z Shift dokładnie co 45°"],
    ["Прямоугольник", "Rectangle", "Прямокутник", "Прамавугольнік", "Prostokąt"],
    ["R. С Shift квадрат", "R. Hold Shift for a square", "R. З Shift квадрат", "R. З Shift квадрат", "R. Z Shift kwadrat"],
    ["Овал", "Ellipse", "Овал", "Авал", "Elipsa"],
    ["O. С Shift круг", "O. Hold Shift for a circle", "O. З Shift коло", "O. З Shift круг", "O. Z Shift koło"],
    ["Текст", "Text", "Текст", "Тэкст", "Tekst"],
    ["T. Щёлкните по фото и пишите", "T. Click the photo and type", "T. Клацніть на фото й пишіть", "T. Пстрыкніце па фота і пішыце", "T. Kliknij zdjęcie i pisz"],
    ["Размыть", "Blur", "Розмити", "Размыць", "Rozmyj"],
    ["U. Обведите лицо или номер", "U. Drag around a face or a number", "U. Обведіть обличчя або номер", "U. Абвядзіце твар або нумар", "U. Obrysuj twarz lub numer"],
    ["Красный", "Red", "Червоний", "Чырвоны", "Czerwony"],
    ["Оранжевый", "Orange", "Помаранчевий", "Аранжавы", "Pomarańczowy"],
    ["Жёлтый", "Yellow", "Жовтий", "Жоўты", "Żółty"],
    ["Зелёный", "Green", "Зелений", "Зялёны", "Zielony"],
    ["Голубой", "Light blue", "Блакитний", "Блакітны", "Błękitny"],
    ["Синий", "Blue", "Синій", "Сіні", "Niebieski"],
    ["Фиолетовый", "Purple", "Фіолетовий", "Фіялетавы", "Fioletowy"],
    ["Белый", "White", "Білий", "Белы", "Biały"],
    ["Чёрный", "Black", "Чорний", "Чорны", "Czarny"],
    ["Слой {}", "Layer {}", "Шар {}", "Слой {}", "Warstwa {}"],
    [" копия", " copy", " копія", " копія", " kopia"],
    ["На этом слое здесь пусто. Чтобы взять кусок фото, выберите слой «Фото»", "This layer is empty here. To take part of the photo, choose the “Photo” layer", "На цьому шарі тут порожньо. Щоб узяти шматок фото, виберіть шар «Фото»", "На гэтым слоі тут пуста. Каб узяць кавалак фота, выберыце слой «Фота»", "Ta warstwa jest tu pusta. Aby wziąć fragment zdjęcia, wybierz warstwę „Zdjęcie”"],
    ["ошибка в программе", "program error", "помилка в програмі", "памылка ў праграме", "błąd programu"],
    ["Группы и режимы наложения этого файла упрощены. Сохранится новый файл, этот не изменится", "Groups and blend modes in this file were simplified. A new file will be saved, this one stays as is", "Групи й режими накладання цього файлу спрощено. Збережеться новий файл, цей не зміниться", "Групы і рэжымы накладання гэтага файла спрошчаны. Захаваецца новы файл, гэты не зменіцца", "Grupy i tryby mieszania w tym pliku zostały uproszczone. Zapisze się nowy plik, ten się nie zmieni"],
    ["файл изменился", "the file has changed", "файл змінився", "файл змяніўся", "plik się zmienił"],
    ["Инструмент недоступен, фото не прочитано целиком: {}", "Tool unavailable, the photo could not be read in full: {}", "Інструмент недоступний, фото не прочитано повністю: {}", "Інструмент недаступны, фота не прачытана цалкам: {}", "Narzędzie niedostępne, nie odczytano całego zdjęcia: {}"],
    ["Этот слой скрыт. Включите его или выберите другой", "This layer is hidden. Show it or choose another one", "Цей шар приховано. Увімкніть його або виберіть інший", "Гэты слой схаваны. Уключыце яго або выберыце іншы", "Ta warstwa jest ukryta. Włącz ją lub wybierz inną"],
    ["снимок не прочитан: {}", "photo not read: {}", "знімок не прочитано: {}", "здымак не прачытаны: {}", "nie odczytano zdjęcia: {}"],
    ["файл снимка изменился, пока вы рисовали", "the photo file changed while you were drawing", "файл знімка змінився, поки ви малювали", "файл здымка змяніўся, пакуль вы малявалі", "plik zdjęcia zmienił się podczas rysowania"],
    ["не удалось сжать: {}", "could not compress: {}", "не вдалося стиснути: {}", "не ўдалося сціснуць: {}", "nie udało się skompresować: {}"],
    ["рисунок", "drawing", "малюнок", "малюнак", "rysunek"],
    ["слой «{}» не прочитан: {}", "layer “{}” not read: {}", "шар «{}» не прочитано: {}", "слой «{}» не прачытаны: {}", "nie odczytano warstwy „{}”: {}"],
    ["Фото", "Photo", "Фото", "Фота", "Zdjęcie"],
    ["в файле .ora нет слоёв", "the .ora file has no layers", "у файлі .ora немає шарів", "у файле .ora няма слаёў", "plik .ora nie ma warstw"],
    ["Рисунок на фото", "Drawing on photo", "Малюнок на фото", "Малюнак на фота", "Rysunek na zdjęciu"],
    ["файл не обновлён: {}", "file not updated: {}", "файл не оновлено: {}", "файл не абноўлены: {}", "nie zaktualizowano pliku: {}"],
    ["копия", "copy", "копія", "копія", "kopia"],
    ["слои", "layers", "шари", "слаі", "warstwy"],
    ["Windows не убрала его в корзину", "Windows did not move it to the Recycle Bin", "Windows не перемістила його в кошик", "Windows не перамясціла яго ў сметніцу", "Windows nie przeniósł go do Kosza"],
    ["Пометка не обновлена: {}", "Mark not updated: {}", "Позначку не оновлено: {}", "Пазнака не абноўлена: {}", "Nie zaktualizowano oznaczenia: {}"],
    ["Сохранено: {}. Прежний файл в корзине", "Saved: {}. The previous file is in the Recycle Bin", "Збережено: {}. Попередній файл у кошику", "Захавана: {}. Ранейшы файл у сметніцы", "Zapisano: {}. Poprzedni plik jest w Koszu"],
    ["Сохранено: {}", "Saved: {}", "Збережено: {}", "Захавана: {}", "Zapisano: {}"],
    ["Оригинал не заменён: {}. Изменённое фото сохранено отдельно: {}", "Original not replaced: {}. The edited photo was saved separately: {}", "Оригінал не замінено: {}. Змінене фото збережено окремо: {}", "Арыгінал не заменены: {}. Змененае фота захавана асобна: {}", "Nie zastąpiono oryginału: {}. Zmienione zdjęcie zapisano osobno: {}"],
    ["Рисунок не сохранён: {}", "Drawing not saved: {}", "Малюнок не збережено: {}", "Малюнак не захаваны: {}", "Nie zapisano rysunku: {}"],
    ["Сохранить", "Save", "Зберегти", "Захаваць", "Zapisz"],
    ["Сохраняю…", "Saving…", "Зберігаю…", "Захоўваю…", "Zapisywanie…"],
    ["Рисунок ещё не сохранён", "Drawing not saved yet", "Малюнок ще не збережено", "Малюнак яшчэ не захаваны", "Rysunek nie jest jeszcze zapisany"],
    ["Рисуйте прямо на фото", "Draw right on the photo", "Малюйте прямо на фото", "Малюйце проста на фота", "Rysuj bezpośrednio na zdjęciu"],
    ["Закончить", "Finish", "Закінчити", "Скончыць", "Zakończ"],
    ["Отменить", "Undo", "Скасувати", "Скасаваць", "Cofnij"],
    ["Вернуть", "Redo", "Повторити", "Паўтарыць", "Ponów"],
    ["Закрашивать фигуры", "Fill shapes", "Зафарбовувати фігури", "Зафарбоўваць фігуры", "Wypełniaj kształty"],
    ["Насколько похожие цвета заливать, клавиши [ и ]", "How similar the filled colors are, [ and ] keys", "Наскільки схожі кольори заливати, клавіші [ і ]", "Наколькі падобныя колеры заліваць, клавішы [ і ]", "Jak podobne kolory wypełniać, klawisze [ i ]"],
    ["Толщина линии и размер букв, клавиши [ и ]", "Line width and letter size, [ and ] keys", "Товщина лінії та розмір літер, клавіші [ і ]", "Таўшчыня лініі і памер літар, клавішы [ і ]", "Grubość linii i rozmiar liter, klawisze [ i ]"],
    ["Слои", "Layers", "Шари", "Слаі", "Warstwy"],
    ["Этот файл не открывается, рисовать не на чем", "This file does not open, there is nothing to draw on", "Цей файл не відкривається, малювати немає на чому", "Гэты файл не адкрываецца, маляваць няма на чым", "Ten plik się nie otwiera, nie ma na czym rysować"],
    ["Открываю слои…", "Opening layers…", "Відкриваю шари…", "Адкрываю слаі…", "Otwieranie warstw…"],
    ["Холст", "Canvas", "Полотно", "Палатно", "Płótno"],
    ["В буфере обмена нет картинки", "There is no picture on the clipboard", "У буфері обміну немає зображення", "У буферы абмену няма выявы", "W schowku nie ma obrazu"],
    ["Новый слой", "New layer", "Новий шар", "Новы слой", "Nowa warstwa"],
    ["Копия слоя", "Duplicate layer", "Копія шару", "Копія слоя", "Powiel warstwę"],
    ["Поднять слой", "Move layer up", "Підняти шар", "Падняць слой", "Przenieś warstwę wyżej"],
    ["Опустить слой", "Move layer down", "Опустити шар", "Апусціць слой", "Przenieś warstwę niżej"],
    ["или перетащите строку", "or drag the row", "або перетягніть рядок", "або перацягніце радок", "lub przeciągnij wiersz"],
    ["Объединить с нижним", "Merge down", "Об’єднати з нижнім", "Аб’яднаць з ніжнім", "Scal z niższą"],
    ["Удалить слой", "Delete layer", "Видалити шар", "Выдаліць слой", "Usuń warstwę"],
    ["Непрозрачность", "Opacity", "Непрозорість", "Непразрыстасць", "Krycie"],
    ["Скрыть слой", "Hide layer", "Приховати шар", "Схаваць слой", "Ukryj warstwę"],
    ["Показать слой", "Show layer", "Показати шар", "Паказаць слой", "Pokaż warstwę"],
    ["Как сохранить рисунок?", "How to save the drawing?", "Як зберегти малюнок?", "Як захаваць малюнак?", "Jak zapisać rysunek?"],
    ["Готовым фото", "As a finished photo", "Готовим фото", "Гатовым фота", "Jako gotowe zdjęcie"],
    ["Рядом появится JPEG, слои сведены в один", "A JPEG appears next to it, layers merged into one", "Поруч з’явиться JPEG, шари зведено в один", "Побач з’явіцца JPEG, слаі зведзены ў адзін", "Obok pojawi się plik JPEG, warstwy połączone w jedną"],
    ["Отдельной копией", "As a separate copy", "Окремою копією", "Асобнай копіяй", "Jako osobna kopia"],
    ["Рядом появится новое фото, оригинал не изменится", "A new photo appears next to it, the original stays as is", "Поруч з’явиться нове фото, оригінал не зміниться", "Побач з’явіцца новае фота, арыгінал не зменіцца", "Obok pojawi się nowe zdjęcie, oryginał się nie zmieni"],
    ["Вместо оригинала", "Replace the original", "Замість оригіналу", "Замест арыгінала", "Zamiast oryginału"],
    ["Со слоями", "With layers", "Із шарами", "Са слаямі", "Z warstwami"],
    ["Обновить этот файл .ora", "Update this .ora file", "Оновити цей файл .ora", "Абнавіць гэты файл .ora", "Zaktualizuj ten plik .ora"],
    ["Файл .ora рядом: продолжить позже или открыть в Krita. Внутри и фото без рисунка", "An .ora file: continue later or open in Krita. Also holds the photo without the drawing", "Файл .ora поруч: продовжити пізніше або відкрити в Krita. Усередині й фото без малюнка", "Файл .ora побач: працягнуць пазней або адкрыць у Krita. Унутры і фота без малюнка", "Plik .ora obok: dokończ później lub otwórz w programie Krita. Zawiera też zdjęcie bez rysunku"],
    ["Не сохранять", "Don't save", "Не зберігати", "Не захоўваць", "Nie zapisuj"],
    ["Рисовать дальше", "Keep drawing", "Малювати далі", "Маляваць далей", "Rysuj dalej"],
    ["Фигуры", "Shapes", "Фігури", "Фігуры", "Kształty"],
    ["линия, стрелка, прямоугольник, овал", "line, arrow, rectangle, oval", "лінія, стрілка, прямокутник, овал", "лінія, стрэлка, прамавугольнік, авал", "linia, strzałka, prostokąt, elipsa"],
    ["Прямоугольник и овал целиком, а не контуром", "Filled rectangle and oval, not just the outline", "Прямокутник і овал повністю, а не контуром", "Прамавугольнік і авал цалкам, а не контурам", "Pełny prostokąt i elipsa, a nie sam kontur"],
    ["Толщина", "Thickness", "Товщина", "Таўшчыня", "Grubość"],
    ["Похожесть цвета", "Color similarity", "Схожість кольору", "Падабенства колеру", "Podobieństwo koloru"],
    ["Как было", "Original", "Як було", "Як было", "Przed zmianami"],
    ["держите кнопку или пробел", "hold the button or Space", "тримайте кнопку або пробіл", "трымайце кнопку або прабел", "przytrzymaj przycisk lub spację"],
    ["Свет и цвет", "Light and color", "Світло й колір", "Святло і колер", "Światło i kolor"],
    ["Все фото", "All photos", "Усі фото", "Усе фота", "Wszystkie zdjęcia"],
    ["сейчас {}", "now {}", "зараз {}", "зараз {}", "teraz {}"],
    ["Найдено", "Found", "Знайдено", "Знойдзена", "Znalezione"],
    ["Вид", "View", "Вигляд", "Выгляд", "Widok"],
    ["порядок, размер миниатюр", "order, thumbnail size", "порядок, розмір мініатюр", "парадак, памер мініяцюр", "kolejność, rozmiar miniatur"],
    ["Порядок", "Order", "Порядок", "Парадак", "Kolejność"],
    ["Слайд-шоу, на одно фото", "Slideshow, per photo", "Слайд-шоу, на одне фото", "Слайд-шоу, на адно фота", "Pokaz slajdów, na jedno zdjęcie"],
    ["Убрать звёздочку", "Remove star", "Прибрати зірочку", "Прыбраць зорачку", "Usuń gwiazdkę"],
    ["пробел", "Space", "пробіл", "прабел", "spacja"],
    ["Ещё", "More", "Ще", "Яшчэ", "Więcej"],
    ["Открыть", "Open", "Відкрити", "Адкрыць", "Otwórz"],
    ["Скрыть", "Hide", "Сховати", "Схаваць", "Ukryj"],
    ["Файлы изменились, нажмите F5", "The files have changed, press F5", "Файли змінилися, натисніть F5", "Файлы змяніліся, націсніце F5", "Pliki się zmieniły, naciśnij F5"],
    ["От каждого набора одинаковых файлов один остаётся", "One of each set of identical files stays", "Від кожного набору однакових файлів один залишається", "Ад кожнага набору аднолькавых файлаў адзін застаецца", "Z każdego zestawu identycznych plików jeden zostaje"],
    ["{} Мп, {}", "{} MP, {}", "{} Мп, {}", "{} Мп, {}", "{} MP, {}"],
    ["Дубликаты", "Duplicates", "Дублікати", "Дублікаты", "Duplikaty"],
    ["Одинаковые файлы и похожие снимки из всех папок", "Identical files and similar photos from all folders", "Однакові файли та схожі знімки з усіх папок", "Аднолькавыя файлы і падобныя здымкі з усіх папак", "Identyczne pliki i podobne zdjęcia ze wszystkich folderów"],
    ["Одинаковые файлы", "Identical files", "Однакові файли", "Аднолькавыя файлы", "Identyczne pliki"],
    ["Похожие снимки", "Similar photos", "Схожі знімки", "Падобныя здымкі", "Podobne zdjęcia"],
    ["Выбрать лишние копии", "Select extra copies", "Вибрати зайві копії", "Выбраць лішнія копіі", "Zaznacz zbędne kopie"],
    ["Выберет одинаковые файлы, кроме одного из каждого набора. Похожие снимки не трогает", "Selects identical files except one of each set. Similar photos are left alone", "Вибере однакові файли, крім одного з кожного набору. Схожі знімки не чіпає", "Выбера аднолькавыя файлы, акрамя аднаго з кожнага набору. Падобныя здымкі не чапае", "Zaznaczy identyczne pliki oprócz jednego z każdego zestawu. Podobnych zdjęć nie rusza"],
    ["Сравниваю фото: {} из {}", "Comparing photos: {} of {}", "Порівнюю фото: {} із {}", "Параўноўваю фота: {} з {}", "Porównywanie zdjęć: {} z {}"],
    ["Ищу одинаковые и похожие снимки…", "Looking for identical and similar photos…", "Шукаю однакові та схожі знімки…", "Шукаю аднолькавыя і падобныя здымкі…", "Szukanie identycznych i podobnych zdjęć…"],
    ["Одинаковых и похожих снимков нет.", "No identical or similar photos.", "Однакових і схожих знімків немає.", "Аднолькавых і падобных здымкаў няма.", "Brak identycznych i podobnych zdjęć."],
    ["Скопировано фото: {}. Вставьте их через Ctrl+V", "Photos copied: {}. Paste them with Ctrl+V", "Скопійовано фото: {}. Вставте їх через Ctrl+V", "Скапіявана фота: {}. Устаўце іх праз Ctrl+V", "Skopiowane zdjęcia: {}. Wklej je przez Ctrl+V"],
    ["Куда переместить фото", "Where to move the photos", "Куди перемістити фото", "Куды перамясціць фота", "Dokąd przenieść zdjęcia"],
    ["Куда скопировать фото", "Where to copy the photos", "Куди скопіювати фото", "Куды скапіяваць фота", "Dokąd skopiować zdjęcia"],
    ["Фото уже лежат в этой папке", "The photos are already in this folder", "Фото вже лежать у цій папці", "Фота ўжо ляжаць у гэтай папцы", "Zdjęcia już są w tym folderze"],
    ["отметки не перенесены: {}", "marks not carried over: {}", "позначки не перенесено: {}", "пазнакі не перанесены: {}", "nie przeniesiono oznaczeń: {}"],
    ["Дождитесь конца переноса, потом закройте окно", "Wait until the transfer finishes, then close the window", "Дочекайтеся кінця перенесення, потім закрийте вікно", "Дачакайцеся канца пераносу, потым закрыйце акно", "Poczekaj na koniec przenoszenia, potem zamknij okno"],
    ["Перемещено фото: {}, папка «{}»", "Photos moved: {}, folder “{}”", "Переміщено фото: {}, папка «{}»", "Перамешчана фота: {}, папка «{}»", "Przeniesione zdjęcia: {}, folder „{}”"],
    ["Скопировано фото: {}, папка «{}»", "Photos copied: {}, folder “{}”", "Скопійовано фото: {}, папка «{}»", "Скапіявана фота: {}, папка «{}»", "Skopiowane zdjęcia: {}, folder „{}”"],
    ["Перемещено фото: {} из {}", "Photos moved: {} of {}", "Переміщено фото: {} із {}", "Перамешчана фота: {} з {}", "Przeniesione zdjęcia: {} z {}"],
    ["Скопировано фото: {} из {}", "Photos copied: {} of {}", "Скопійовано фото: {} із {}", "Скапіявана фота: {} з {}", "Skopiowane zdjęcia: {} z {}"],
    ["Отменять нечего. Удалённые фото можно вернуть из корзины Windows", "Nothing to undo. Deleted photos can be restored from the Windows Recycle Bin", "Скасовувати нічого. Видалені фото можна повернути з кошика Windows", "Скасоўваць няма чаго. Выдаленыя фота можна вярнуць са сметніцы Windows", "Nie ma czego cofać. Usunięte zdjęcia można przywrócić z Kosza Windows"],
    ["Звёздочки как прежде", "Stars restored", "Зірочки як раніше", "Зорачкі як раней", "Przywrócono gwiazdki"],
    ["Поворот отменён", "Rotation undone", "Поворот скасовано", "Паварот скасаваны", "Cofnięto obrót"],
    ["Перенос отменён, вернулось фото: {}", "Move undone, photos returned: {}", "Перенесення скасовано, повернулося фото: {}", "Перанос скасаваны, вярнулася фота: {}", "Cofnięto przeniesienie, zdjęcia: {}"],
    ["Вернулось фото: {} из {}", "Photos returned: {} of {}", "Повернулося фото: {} із {}", "Вярнулася фота: {} з {}", "Wróciły zdjęcia: {} z {}"],
    ["Выбрано фото: {}", "Photos selected: {}", "Вибрано фото: {}", "Выбрана фота: {}", "Wybrane zdjęcia: {}"],
    ["Снять выбор", "Clear selection", "Зняти вибір", "Зняць выбар", "Odznacz"],
    ["Отметить звёздочкой", "Star", "Позначити зірочкою", "Пазначыць зорачкай", "Oznacz gwiazdką"],
    ["Скопировать в папку", "Copy to folder", "Скопіювати в папку", "Скапіяваць у папку", "Kopiuj do folderu"],
    ["Переместить в папку", "Move to folder", "Перемістити в папку", "Перамясціць у папку", "Przenieś do folderu"],
    ["Перемещаю…", "Moving…", "Переміщую…", "Перамяшчаю…", "Przenoszenie…"],
    ["Копирую…", "Copying…", "Копіюю…", "Капірую…", "Kopiowanie…"],
    ["Выбрать", "Select", "Вибрати", "Выбраць", "Wybierz"],
    ["Папка с фото", "Photo folder", "Папка з фото", "Папка з фота", "Folder ze zdjęciami"],
    ["В корзине фото: {} из {}. {}", "Photos in the bin: {} of {}. {}", "У кошику фото: {} із {}. {}", "У сметніцы фота: {} з {}. {}", "Zdjęcia w Koszu: {} z {}. {}"],
    ["Править", "Edit", "Редагувати", "Правіць", "Edytuj"],
    ["E. Обрезка, горизонт, свет и цвет", "E. Crop, horizon, light and color", "E. Обрізання, горизонт, світло й колір", "E. Абрэзка, гарызонт, святло і колер", "E. Kadrowanie, horyzont, światło i kolor"],
    ["Свободно", "Free", "Вільно", "Свабодна", "Dowolnie"],
    ["Как снимок", "Original", "Як знімок", "Як здымак", "Jak zdjęcie"],
    ["файл снимка изменился, пока его правили", "the photo file changed while you were editing", "файл знімка змінився, поки його редагували", "файл здымка змяніўся, пакуль яго правілі", "plik zdjęcia zmienił się podczas edycji"],
    ["правка", "edited", "редаговане", "праўка", "edycja"],
    ["Фото не сохранено: {}", "Photo not saved: {}", "Фото не збережено: {}", "Фота не захавана: {}", "Nie zapisano zdjęcia: {}"],
    ["Этот файл не открывается, править нечего", "This file does not open, there is nothing to edit", "Цей файл не відкривається, редагувати нічого", "Гэты файл не адкрываецца, правіць няма чаго", "Ten plik się nie otwiera, nie ma czego edytować"],
    ["Как сохранить фото?", "How to save the photo?", "Як зберегти фото?", "Як захаваць фота?", "Jak zapisać zdjęcie?"],
    ["Править дальше", "Keep editing", "Редагувати далі", "Правіць далей", "Edytuj dalej"],
    ["Щёлкните, чтобы вернуть ноль", "Click to reset to zero", "Клацніть, щоб повернути нуль", "Пстрыкніце, каб вярнуць нуль", "Kliknij, aby wrócić do zera"],
    ["Кадр", "Frame", "Кадр", "Кадр", "Kadr"],
    ["Ещё один щелчок ставит рамку на бок", "Click again to turn the frame sideways", "Ще одне клацання ставить рамку на бік", "Яшчэ адна пстрычка ставіць рамку на бок", "Kolejne kliknięcie obraca ramkę na bok"],
    ["Горизонт", "Horizon", "Горизонт", "Гарызонт", "Horyzont"],
    ["Улучшить", "Enhance", "Покращити", "Палепшыць", "Ulepsz"],
    ["Подобрать свет по снимку. Потом можно поправить ползунками", "Set the light from the photo. You can fine-tune it with the sliders", "Підібрати світло за знімком. Потім можна підправити повзунками", "Падабраць святло па здымку. Потым можна паправіць паўзункамі", "Dobierz światło do zdjęcia. Potem można je poprawić suwakami"],
    ["Яркость", "Brightness", "Яскравість", "Яркасць", "Jasność"],
    ["Контраст", "Contrast", "Контраст", "Кантраст", "Kontrast"],
    ["Тени", "Shadows", "Тіні", "Цені", "Cienie"],
    ["Светлые места", "Highlights", "Світлі місця", "Светлыя месцы", "Światła"],
    ["Цвет", "Color", "Колір", "Колер", "Kolor"],
    ["Теплота", "Warmth", "Теплота", "Цеплыня", "Ciepło"],
    ["Оттенок", "Tint", "Відтінок", "Адценне", "Odcień"],
    ["Насыщенность", "Saturation", "Насиченість", "Насычанасць", "Nasycenie"],
    ["Сбросить всё", "Reset all", "Скинути все", "Скінуць усё", "Resetuj wszystko"],
    ["Красные глаза", "Red eyes", "Червоні очі", "Чырвоныя вочы", "Czerwone oczy"],
    ["Щёлкните по красному зрачку, второй щелчок вернёт как было. Колесо приближает", "Click a red pupil, a second click brings it back. The wheel zooms in", "Клацніть по червоній зіниці, друге клацання поверне як було. Коліщатко наближає", "Пстрыкніце па чырвонай зрэнцы, другая пстрычка верне як было. Колца набліжае", "Kliknij czerwoną źrenicę, drugie kliknięcie przywróci poprzedni wygląd. Kółko przybliża"],
    ["Красного зрачка здесь не видно. Приблизьте колесом и щёлкните точнее", "No red pupil found here. Zoom in with the wheel and click more precisely", "Червоної зіниці тут не видно. Наблизьте коліщатком і клацніть точніше", "Чырвонай зрэнкі тут не відаць. Наблізьце колцам і пстрыкніце дакладней", "Nie widać tu czerwonej źrenicy. Przybliż kółkiem i kliknij dokładniej"],
    ["Убрать фон", "Remove background", "Прибрати фон", "Прыбраць фон", "Usuń tło"],
    ["без фона", "no background", "без фону", "без фону", "bez tła"],
    ["Новый файл PNG с прозрачным фоном, оригинал не изменится", "A new PNG file with a transparent background, the original stays as it is", "Новий файл PNG з прозорим фоном, оригінал не зміниться", "Новы файл PNG з празрыстым фонам, арыгінал не зменіцца", "Nowy plik PNG z przezroczystym tłem, oryginał się nie zmieni"],
    ["Результат", "Result", "Результат", "Вынік", "Wynik"],
    ["Ищу границу…", "Finding the edge…", "Шукаю межу…", "Шукаю мяжу…", "Szukam krawędzi…"],
    ["Обведите предмет рамкой", "Draw a frame around the subject", "Обведіть предмет рамкою", "Абвядзіце прадмет рамкай", "Obrysuj obiekt ramką"],
    ["Ничего не нашлось. Закрасьте предмет кистью «Оставить»", "Nothing found. Paint the subject with the Keep brush", "Нічого не знайдено. Зафарбуйте предмет пензлем «Залишити»", "Нічога не знайшлося. Зафарбуйце прадмет пэндзлем «Пакінуць»", "Nic nie znaleziono. Zamaluj obiekt pędzlem „Zostaw”"],
    ["Новая рамка заменит прежнюю", "A new frame replaces the old one", "Нова рамка замінить попередню", "Новая рамка заменіць ранейшую", "Nowa ramka zastąpi poprzednią"],
    ["Проведите по тому, что пропало", "Paint over what is missing", "Проведіть по тому, що зникло", "Правядзіце па тым, што знікла", "Zamaluj to, co zniknęło"],
    ["Проведите по лишнему", "Paint over what should go", "Проведіть по зайвому", "Правядзіце па лішнім", "Zamaluj to, co zbędne"],
    ["Рамка", "Frame", "Рамка", "Рамка", "Ramka"],
    ["Оставить", "Keep", "Залишити", "Пакінуць", "Zostaw"],
    ["Убрать", "Remove", "Прибрати", "Прыбраць", "Usuń"],
    ["Размер кисти", "Brush size", "Розмір пензля", "Памер пэндзля", "Rozmiar pędzla"],
    ["Фото без фона", "Photo without background", "Фото без фону", "Фота без фону", "Zdjęcie bez tła"],
    ["Сохранить фото без фона?", "Save the photo without its background?", "Зберегти фото без фону?", "Захаваць фота без фону?", "Zapisać zdjęcie bez tła?"],
    ["Лицензии", "Licenses", "Ліцензії", "Ліцэнзіі", "Licencje"],
    ["Открытые программы, которые помогли собрать Viewer", "Open-source software used in Viewer", "Відкриті програми, які допомогли зібрати Viewer", "Адкрытыя праграмы, якія дапамаглі сабраць Viewer", "Otwarte oprogramowanie użyte w Viewerze"],
    ["Не открылось: {}", "Could not open: {}", "Не відкрилося: {}", "Не адкрылася: {}", "Nie udało się otworzyć: {}"],
    ["Альбомы", "Albums", "Альбоми", "Альбомы", "Albumy"],
    ["Без названия", "Untitled", "Без назви", "Без назвы", "Bez nazwy"],
    ["Альбом не сохранён: {}", "Album not saved: {}", "Альбом не збережено: {}", "Альбом не захаваны: {}", "Nie zapisano albumu: {}"],
    ["В альбоме «{}» новых фото: {}", "Added to “{}”, photos: {}", "В альбомі «{}» нових фото: {}", "У альбоме «{}» новых фота: {}", "Nowe zdjęcia w albumie „{}”: {}"],
    ["Убрано из альбома «{}»: {}. Сами файлы на месте", "Removed from “{}”: {}. The files are untouched", "Прибрано з альбому «{}»: {}. Самі файли на місці", "Прыбрана з альбома «{}»: {}. Самі файлы на месцы", "Usunięto z albumu „{}”: {}. Pliki zostały na miejscu"],
    ["Альбом «{}» удалён, сами фото на месте", "Album “{}” deleted, the photos are untouched", "Альбом «{}» видалено, самі фото на місці", "Альбом «{}» выдалены, самі фота на месцы", "Usunięto album „{}”, zdjęcia zostały na miejscu"],
    ["Переименовать альбом", "Rename album", "Перейменувати альбом", "Перайменаваць альбом", "Zmień nazwę albumu"],
    ["Добавить в альбом", "Add to album", "Додати до альбому", "Дадаць у альбом", "Dodaj do albumu"],
    ["Убрать из альбома", "Remove from album", "Прибрати з альбому", "Прыбраць з альбома", "Usuń z albumu"],
    ["Удалить альбом", "Delete album", "Видалити альбом", "Выдаліць альбом", "Usuń album"],
    ["Сами фото останутся в своих папках", "The photos stay in their folders", "Самі фото залишаться у своїх папках", "Самі фота застануцца ў сваіх папках", "Zdjęcia pozostaną w swoich folderach"],
    ["Уже в альбоме. Щелчок уберёт из него", "Already in the album. Click to remove", "Уже в альбомі. Клацання прибере з нього", "Ужо ў альбоме. Пстрычка прыбярэ з яго", "Już w albumie. Kliknięcie usunie z niego"],
    ["Название нового альбома", "New album name", "Назва нового альбому", "Назва новага альбома", "Nazwa nowego albumu"],
    ["Создать", "Create", "Створити", "Стварыць", "Utwórz"],
    ["Альбомы как прежде", "Albums restored", "Альбоми як раніше", "Альбомы як раней", "Przywrócono albumy"],
    ["В этом альбоме больше нет фото.", "This album has no photos left.", "У цьому альбомі більше немає фото.", "У гэтым альбоме больш няма фота.", "W tym albumie nie ma już zdjęć."],
    ["Подпись", "Caption", "Підпис", "Подпіс", "Podpis"],
    ["Добавить подпись", "Add a caption", "Додати підпис", "Дадаць подпіс", "Dodaj podpis"],
    ["Подпись не сохранена: {}", "Caption not saved: {}", "Підпис не збережено: {}", "Подпіс не захаваны: {}", "Nie zapisano podpisu: {}"],
    ["Читаю сведения о фото…", "Reading photo details…", "Читаю відомості про фото…", "Чытаю звесткі пра фота…", "Odczytywanie danych zdjęć…"],
    ["Не сохранено: {}", "Not saved: {}", "Не збережено: {}", "Не захавана: {}", "Nie zapisano: {}"],
    ["Подпись как прежде", "Caption restored", "Підпис як раніше", "Подпіс як раней", "Przywrócono podpis"],
    ["Метки как прежде", "Tags restored", "Мітки як раніше", "Меткі як раней", "Przywrócono tagi"],
    ["Ещё читаю сведения о выбранных фото, попробуйте чуть позже", "Still reading the selected photos, try again in a moment", "Ще читаю відомості про вибрані фото, спробуйте трохи пізніше", "Яшчэ чытаю звесткі пра выбраныя фота, паспрабуйце крыху пазней", "Trwa odczyt wybranych zdjęć, spróbuj za chwilę"],
    ["Метки изменены, фото: {}", "Tags changed, photos: {}", "Мітки змінено, фото: {}", "Меткі зменены, фота: {}", "Zmieniono tagi, zdjęcia: {}"],
    ["Метки, выбрано фото: {}", "Tags, photos selected: {}", "Мітки, вибрано фото: {}", "Меткі, выбрана фота: {}", "Tagi, wybrane zdjęcia: {}"],
    ["Метки", "Tags", "Мітки", "Меткі", "Tagi"],
    ["Найти все фото с этой меткой", "Find all photos with this tag", "Знайти всі фото з цією міткою", "Знайсці ўсе фота з гэтай меткай", "Znajdź wszystkie zdjęcia z tym tagiem"],
    ["Убрать метку {}", "Remove tag {}", "Прибрати мітку {}", "Прыбраць метку {}", "Usuń tag {}"],
    ["Добавить метку", "Add a tag", "Додати мітку", "Дадаць метку", "Dodaj tag"],
    ["Рамка обрезки", "Crop frame", "Рамка обрізання", "Рамка абрэзкі", "Ramka kadrowania"],
    ["Получилось не для всех фото: {} из {}. Остальные с тех пор изменились", "Done for some photos only: {} of {}. The rest have changed since", "Вийшло не для всіх фото: {} із {}. Решта відтоді змінилася", "Атрымалася не для ўсіх фота: {} з {}. Астатнія з таго часу змяніліся", "Udało się nie dla wszystkich zdjęć: {} z {}. Pozostałe od tego czasu się zmieniły"],
    ["Повторять нечего", "Nothing to redo", "Повторювати нічого", "Паўтараць няма чаго", "Nie ma czego ponawiać"],
    ["Сделано снова", "Done again", "Зроблено знову", "Зроблена зноў", "Wykonano ponownie"],
    ["Прежние имена вернулись, фото: {}", "Previous names restored, photos: {}", "Попередні назви повернулися, фото: {}", "Ранейшыя назвы вярнуліся, фота: {}", "Przywrócono poprzednie nazwy, zdjęcia: {}"],
    ["Переименовано фото: {}", "Photos renamed: {}", "Перейменовано фото: {}", "Перайменавана фота: {}", "Zmieniono nazwy zdjęć: {}"],
    ["Переименовано фото: {} из {}", "Photos renamed: {} of {}", "Перейменовано фото: {} із {}", "Перайменавана фота: {} з {}", "Zmieniono nazwy zdjęć: {} z {}"],
    ["Переименовать", "Rename", "Перейменувати", "Перайменаваць", "Zmień nazwę"],
    ["Название, например Крым", "Title, for example Crete", "Назва, наприклад Карпати", "Назва, напрыклад Нарач", "Nazwa, na przykład Mazury"],
    ["Новое имя", "New name", "Нова назва", "Новая назва", "Nowa nazwa"],
    ["Дата съёмки в начале", "Start with the date taken", "Дата зйомки на початку", "Дата здымкі ў пачатку", "Data wykonania na początku"],
    ["В имени не может быть {}", "A name cannot contain {}", "У назві не може бути {}", "У назве не можа быць {}", "Nazwa nie może zawierać {}"],
    ["Введите имя", "Enter a name", "Введіть назву", "Увядзіце назву", "Wpisz nazwę"],
    ["Такое имя в этой папке уже есть", "This name is already used in the folder", "Така назва в цій папці вже є", "Такая назва ў гэтай папцы ўжо ёсць", "Taka nazwa już istnieje w tym folderze"],
    ["Без даты съёмки фото: {}, в их именах даты не будет", "Photos without a date taken: {}, their names will have no date", "Без дати зйомки фото: {}, у їхніх назвах дати не буде", "Без даты здымкі фота: {}, у іх назвах даты не будзе", "Zdjęcia bez daty wykonania: {}, w ich nazwach nie będzie daty"],
    ["Сохранить имя", "Save name", "Зберегти назву", "Захаваць назву", "Zapisz nazwę"],
    ["Маленькая", "Small", "Маленька", "Маленькая", "Mała"],
    ["Средняя", "Medium", "Середня", "Сярэдняя", "Średnia"],
    ["Большая", "Large", "Велика", "Вялікая", "Duża"],
    ["Уменьшенная копия", "Smaller copy", "Зменшена копія", "Паменшаная копія", "Zmniejszona kopia"],
    ["{} точек", "{} px", "{} точок", "{} кропак", "{} px"],
    ["JPEG для письма или чата. Дата и камера остаются, место съёмки убирается. Оригинал не меняется", "A JPEG for email or chat. Date and camera stay, the location is removed. The original is not changed", "JPEG для листа або чату. Дата й камера залишаються, місце зйомки прибирається. Оригінал не змінюється", "JPEG для ліста або чата. Дата і камера застаюцца, месца здымкі прыбіраецца. Арыгінал не змяняецца", "JPEG do e-maila lub czatu. Data i aparat zostają, miejsce wykonania jest usuwane. Oryginał się nie zmienia"],
    ["Потом вставьте через Ctrl+V", "Then paste with Ctrl+V", "Потім вставте через Ctrl+V", "Потым устаўце праз Ctrl+V", "Potem wklej przez Ctrl+V"],
    ["В папку…", "To folder…", "У папку…", "У папку…", "Do folderu…"],
    ["Куда сохранить копии", "Where to save the copies", "Куди зберегти копії", "Куды захаваць копіі", "Gdzie zapisać kopie"],
    ["Готовлю копии: {} из {}", "Preparing copies: {} of {}", "Готую копії: {} із {}", "Рыхтую копіі: {} з {}", "Przygotowuję kopie: {} z {}"],
    ["Готово копий: {} из {}. {}", "Copies ready: {} of {}. {}", "Готово копій: {} із {}. {}", "Гатова копій: {} з {}. {}", "Gotowe kopie: {} z {}. {}"],
    ["Сохранено копий: {}, {}, папка «{}»", "Copies saved: {}, {}, folder “{}”", "Збережено копій: {}, {}, папка «{}»", "Захавана копій: {}, {}, папка «{}»", "Zapisane kopie: {}, {}, folder „{}”"],
    ["Готово копий: {}, {}. Вставьте их через Ctrl+V", "Copies ready: {}, {}. Paste them with Ctrl+V", "Готово копій: {}, {}. Вставте їх через Ctrl+V", "Гатова копій: {}, {}. Устаўце іх праз Ctrl+V", "Gotowe kopie: {}, {}. Wklej je przez Ctrl+V"],
    ["Печать", "Print", "Друк", "Друк", "Drukuj"],
    ["Окно печати не открылось: {}", "The print window did not open: {}", "Вікно друку не відкрилося: {}", "Акно друку не адкрылася: {}", "Okno drukowania się nie otworzyło: {}"],
    ["Сравнить", "Compare", "Порівняти", "Параўнаць", "Porównaj"],
    ["Сравнение", "Comparison", "Порівняння", "Параўнанне", "Porównanie"],
    ["Колесо приближает оба, двойной щелчок показывает 1:1", "The wheel zooms both, a double click shows 1:1", "Коліщатко наближає обидва, подвійне клацання показує 1:1", "Колца набліжае абодва, двайная пстрычка паказвае 1:1", "Kółko przybliża oba, dwukrotne kliknięcie pokazuje 1:1"],
    ["Удалить в корзину: {}", "Move to Recycle Bin: {}", "Видалити в кошик: {}", "Выдаліць у сметніцу: {}", "Przenieś do Kosza: {}"],
    ["Убрать звёздочку: {}", "Remove star: {}", "Прибрати зірочку: {}", "Прыбраць зорачку: {}", "Usuń gwiazdkę: {}"],
    ["Отметить звёздочкой: {}", "Add star: {}", "Позначити зірочкою: {}", "Адзначыць зорачкай: {}", "Dodaj gwiazdkę: {}"],
    ["Не удалось перетащить: {}", "Could not drag: {}", "Не вдалося перетягнути: {}", "Не ўдалося перацягнуць: {}", "Nie udało się przeciągnąć: {}"],
    ["Тема", "Theme", "Тема", "Тэма", "Motyw"],
    ["Как в Windows", "Same as Windows", "Як у Windows", "Як у Windows", "Jak w Windows"],
    ["Тёмная", "Dark", "Темна", "Цёмная", "Ciemny"],
    ["Светлая", "Light", "Світла", "Светлая", "Jasny"],
    ["Нужно дополнение Windows", "A Windows extension is needed", "Потрібне доповнення Windows", "Патрэбна дапаўненне Windows", "Potrzebne rozszerzenie Windows"],
    ["Windows не открывает этот файл {}", "Windows cannot open this {} file", "Windows не відкриває цей файл {}", "Windows не адкрывае гэты файл {}", "Windows nie otwiera tego pliku {}"],
    ["Для таких файлов нужны дополнения из Microsoft Store. Если они уже стоят, файл повреждён", "Files like this need extensions from Microsoft Store. If they are already installed, the file is damaged", "Для таких файлів потрібні доповнення з Microsoft Store. Якщо вони вже встановлені, файл пошкоджено", "Для такіх файлаў патрэбны дапаўненні з Microsoft Store. Калі яны ўжо ўсталяваны, файл пашкоджаны", "Takie pliki wymagają rozszerzeń z Microsoft Store. Jeśli są już zainstalowane, plik jest uszkodzony"],
    ["Открыть в Microsoft Store", "Open in Microsoft Store", "Відкрити в Microsoft Store", "Адкрыць у Microsoft Store", "Otwórz w Microsoft Store"],
    ["Microsoft Store не открылся: {}", "Microsoft Store did not open: {}", "Microsoft Store не відкрився: {}", "Microsoft Store не адкрыўся: {}", "Microsoft Store się nie otworzył: {}"],
    ["Проверить снова", "Check again", "Перевірити знову", "Праверыць зноў", "Sprawdź ponownie"],
    ["{} КБ", "{} KB", "{} КБ", "{} КБ", "{} KB"],
    ["{} МБ", "{} MB", "{} МБ", "{} МБ", "{} MB"],
    ["Файл", "File", "Файл", "Файл", "Plik"],
    ["1/{} с", "1/{} s", "1/{} с", "1/{} с", "1/{} s"],
    ["{} с", "{} s", "{} с", "{} с", "{} s"],
    ["Камера", "Camera", "Камера", "Камера", "Aparat"],
    ["Объектив", "Lens", "Об’єктив", "Аб’ектыў", "Obiektyw"],
    ["Экспозиция", "Exposure", "Експозиція", "Экспазіцыя", "Ekspozycja"],
    [", как {} мм на плёнке", ", {} mm equivalent", ", як {} мм на плівці", ", як {} мм на плёнцы", ", odpowiednik {} mm"],
    ["Фокусное расстояние", "Focal length", "Фокусна відстань", "Фокусная адлегласць", "Ogniskowa"],
    ["{} мм{}", "{} mm{}", "{} мм{}", "{} мм{}", "{} mm{}"],
    ["Размер", "Dimensions", "Розмір", "Памер", "Wymiary"],
    ["{} × {}, {} Мп", "{} × {}, {} MP", "{} × {}, {} Мп", "{} × {}, {} Мп", "{} × {}, {} MP"],
    ["на этом диске нет корзины, файл оставлен на месте", "this drive has no Recycle Bin, the file was left in place", "на цьому диску немає кошика, файл залишено на місці", "на гэтым дыску няма сметніцы, файл пакінуты на месцы", "ten dysk nie ma Kosza, plik pozostał na miejscu"],
    ["Windows не удалила файл", "Windows did not delete the file", "Windows не видалила файл", "Windows не выдаліла файл", "Windows nie usunął pliku"],
    ["файл занят или защищён (код {})", "the file is in use or protected (code {})", "файл зайнятий або захищений (код {})", "файл заняты або абаронены (код {})", "plik jest używany lub chroniony (kod {})"],
    ["Внутри не JPEG, а другой формат.", "This is not a JPEG inside but another format.", "Усередині не JPEG, а інший формат.", "Унутры не JPEG, а іншы фармат.", "To nie jest JPEG, tylko inny format."],
    ["Такую редкую разновидность JPEG программа не проверяет.", "The program does not check this rare kind of JPEG.", "Такий рідкісний різновид JPEG програма не перевіряє.", "Такую рэдкую разнавіднасць JPEG праграма не правярае.", "Program nie sprawdza tej rzadkiej odmiany JPEG."],
    ["Явных повреждений не найдено, копия не нужна.", "No obvious damage found, no copy needed.", "Явних пошкоджень не знайдено, копія не потрібна.", "Відавочных пашкоджанняў не знойдзена, копія не патрэбна.", "Nie znaleziono wyraźnych uszkodzeń, kopia niepotrzebna."],
    ["Заголовок повреждён.", "The header is damaged.", "Заголовок пошкоджено.", "Загаловак пашкоджаны.", "Nagłówek jest uszkodzony."],
    ["Восстановить не удалось: данных снимка не осталось или нет целого JPEG с той же камеры в этой папке.", "Could not recover: no photo data is left, or this folder has no intact JPEG from the same camera.", "Відновити не вдалося: даних знімка не залишилося або в цій папці немає цілого JPEG з тієї самої камери.", "Аднавіць не ўдалося: даных здымка не засталося або ў гэтай папцы няма цэлага JPEG з той жа камеры.", "Nie udało się odzyskać: nie ma już danych zdjęcia lub w tym folderze brakuje całego pliku JPEG z tego samego aparatu."],
    ["снято ", "taken ", "знято ", "знята ", "wykonano "],
    ["файл от ", "file from ", "файл від ", "файл ад ", "plik z "],
    ["дата неизвестна", "date unknown", "дата невідома", "дата невядомая", "data nieznana"],
    ["Без даты", "No date", "Без дати", "Без даты", "Bez daty"],
    [".viewer.ini не в UTF-8, файл не изменён", ".viewer.ini is not UTF-8, the file was not changed", ".viewer.ini не в UTF-8, файл не змінено", ".viewer.ini не ў UTF-8, файл не зменены", ".viewer.ini nie jest w UTF-8, pliku nie zmieniono"],
    ["файл со слоями вышел бы больше 4 ГБ", "the layered file would exceed 4 GB", "файл із шарами вийшов би більшим за 4 ГБ", "файл са слаямі выйшаў бы большым за 4 ГБ", "plik z warstwami przekroczyłby 4 GB"],
    ["файл .ora повреждён или это не .ora", "the .ora file is damaged or is not an .ora file", "файл .ora пошкоджено або це не .ora", "файл .ora пашкоджаны або гэта не .ora", "plik .ora jest uszkodzony lub to nie jest .ora"],
    ["в файле .ora нет или испорчено: {}", "missing or damaged in the .ora file: {}", "у файлі .ora немає або зіпсовано: {}", "у файле .ora няма або сапсавана: {}", "w pliku .ora brakuje lub jest uszkodzone: {}"],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_translated() {
        let cyrillic = |s: &str| s.chars().any(|c| ('а'..='я').contains(&c) || ('А'..='Я').contains(&c));
        let table: HashMap<_, _> = WORDS.iter().map(|row| (row[0], row)).collect();
        assert_eq!(table.len(), WORDS.len(), "повторы в таблице");
        for row in WORDS {
            for (lang, text) in row.iter().enumerate() {
                let foreign = match lang { 0 => false, 2 => text.contains(['ы', 'э', 'ё', 'ъ', 'ў']), 3 => text.contains(['и', 'И', 'щ', 'ъ', 'ї', 'є']), _ => cyrillic(text) };
                assert!(!foreign && !text.is_empty() && text.matches("{}").count() == row[0].matches("{}").count(), "{}: {text}", row[0]);
            }
        }
        let inner = ["WIC недоступен", " (починено", "запись", "с", "со", "по", "з", "із", "са", "до", "па", "да"];
        let mut used = vec![];
        for (file, code) in [
            ("main", include_str!("main.rs")), ("sketch", include_str!("sketch.rs")), ("image", include_str!("image.rs")), ("files", include_str!("files.rs")),
            ("repair", include_str!("repair.rs")), ("library", include_str!("library.rs")), ("edit", include_str!("edit.rs")), ("group", include_str!("group.rs")), ("twins", include_str!("twins.rs")), ("watch", include_str!("watch.rs")), ("shell", include_str!("shell.rs")), ("setup", include_str!("setup.rs")), ("ora", include_str!("ora.rs")), ("look", include_str!("look.rs")),
            ("timeline", include_str!("timeline.rs")), ("rename", include_str!("rename.rs")), ("cutout", include_str!("cutout.rs")), ("tags", include_str!("tags.rs")), ("albums", include_str!("albums.rs")), ("share", include_str!("share.rs")), ("compare", include_str!("compare.rs")), ("progressive", include_str!("repair/progressive.rs")),
        ] {
            let code = code.split("#[cfg(test)]\nmod").next().unwrap().split("#[cfg(test)]\npub mod").next().unwrap();
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("[\"")) {
                let line = line.split(" // ").next().unwrap();
                let parts: Vec<_> = line.split('"').collect();
                for i in (1..parts.len()).step_by(2).filter(|&i| cyrillic(parts[i]) && !inner.contains(&parts[i])) {
                    let text = parts[i].replace("\\n", "\n");
                    assert!(table.contains_key(&text[..]), "{file}: нет перевода: {text}");
                    let listed = line.contains("const ") || line.trim_start().starts_with("(\"") || line.trim_start().starts_with("[(\"") || line.trim_start().starts_with("(Tool::");
                    assert!(listed || (parts[i - 1].ends_with("tr(") && !parts[i - 1].ends_with("_str(")) || parts[i - 1].ends_with("tf!(") || parts[i - 1].ends_with("lang::all("), "{file}: мимо перевода: {text}");
                    used.push(text);
                }
            }
        }
        let lost: Vec<_> = WORDS.iter().map(|row| row[0]).filter(|ru| !used.iter().any(|u| u == ru)).collect();
        assert!(lost.is_empty(), "лишнее в таблице: {lost:?}");
        assert_eq!(tf!("{} не удалён: {}", "a{}b", 5), "a{}b не удалён: 5");
        set(1);
        assert_eq!(tf!("{} не удалён: {}", "a{}b", 5), "a{}b not deleted: 5");
        set(4);
        assert_eq!(tr("Настройки"), "Ustawienia");
    }
}
