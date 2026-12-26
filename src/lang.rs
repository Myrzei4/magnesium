use std::{collections::HashMap, fmt::Display, sync::LazyLock};

pub const LANGS: [(&str, &str); 2] = [("ru", "Русский"), ("en", "English")];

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

pub fn russian() -> bool {
    now() == 0
}

pub fn tr(text: &str) -> &str {
    static TABLE: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| EN.iter().copied().collect());
    if russian() { text } else { TABLE.get(text).copied().unwrap_or(text) }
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

const EN: &[(&str, &str)] = &[
    ("по имени", "by name"),
    ("сначала старые", "oldest first"),
    ("сначала новые", "newest first"),
    ("починка прервалась из-за ошибки в программе", "the repair stopped because of a program error"),
    ("Проверено JPEG: {}", "JPEG files checked: {}"),
    (" из {}, остановлено", " of {}, stopped"),
    (", новых повреждений не найдено", ", no new damage found"),
    (", исправлено: {}", ", repaired: {}"),
    (", исправлено: {}, не удалось: {}", ", repaired: {}, failed: {}"),
    ("\n…и ещё {}", "\n…and {} more"),
    ("Звёздочка не сохранена: {}", "Star not saved: {}"),
    ("Поворот не сохранён: {}", "Rotation not saved: {}"),
    ("Пауза. Пробел: дальше, Esc: выход", "Paused. Space: resume, Esc: exit"),
    ("Пробел: пауза, стрелки: листать, Esc или щелчок: выход", "Space: pause, arrows: browse, Esc or click: exit"),
    ("Файл скопирован, вставьте его через Ctrl+V", "File copied, paste it with Ctrl+V"),
    ("Не скопировано: {}", "Not copied: {}"),
    ("Проводник не открылся: {}", "Explorer did not open: {}"),
    ("Удалить в корзину?", "Move to Recycle Bin?"),
    ("В корзину", "Move to bin"),
    ("Отмена", "Cancel"),
    ("В корзине: {}", "Moved to Recycle Bin: {}"),
    ("{} не удалён: {}", "{} not deleted: {}"),
    ("Выбрать другую папку", "Choose another folder"),
    ("Отменить поиск", "Clear search"),
    ("Поиск", "Search"),
    (
        "Ctrl+F. По именам файлов и папок и по дате съёмки:\n2019, июль 2019, 3 июля, 03.07.2019\n2018–2020, июнь–август 2019, с 3 по 15 июля",
        "Ctrl+F. By file and folder names and by date taken:\n2019, July 2019, July 3, 2019-07-03\n2018–2020, June–August 2019, from 3 to 15 July",
    ),
    ("Слайд-шоу", "Slideshow"),
    ("С выбранного фото, Ctrl+4", "From the selected photo, Ctrl+4"),
    (" с", " s"),
    ("Сколько секунд показывать фото. Потяните или щёлкните, чтобы ввести", "Seconds per photo. Drag, or click to type"),
    ("Все фото из всех папок по месяцам", "All photos from all folders by month"),
    ("Со звёздочкой", "Starred"),
    ("Папки", "Folders"),
    ("Найти и починить повреждённые", "Find and repair damaged"),
    ("Звёздочка", "Star"),
    ("Не читается", "Unreadable"),
    ("Дата ещё не прочитана", "Date not read yet"),
    ("Шкала лет", "Year scale"),
    ("{} фото", "{} photos"),
    ("Снято", "Taken"),
    ("Файл изменён, даты съёмки нет", "File modified, no date taken"),
    ("Папка", "Folder"),
    ("Сведения", "Details"),
    ("Закрыть сведения", "Close details"),
    ("  загрузка…", "  loading…"),
    ("Не удалось открыть файл", "Could not open the file"),
    ("Загрузка…", "Loading…"),
    ("копия не создана: {}", "copy not created: {}"),
    ("копия не записана: {}", "copy not written: {}"),
    ("слишком много копий рядом", "too many copies in this folder"),
    ("починено", "repaired"),
    ("Копия уже есть.", "A copy already exists."),
    ("файл в облаке и не скачан, не проверен", "the file is in the cloud and not downloaded, so not checked"),
    (", заголовок с другого фото, цвета могут отличаться", ", header taken from another photo, colors may differ"),
    (", мелких деталей {}%", ", fine detail {}%"),
    ("Сохранено «{}»: уцелело примерно {}% снимка{}{}", "Saved “{}”: about {}% of the photo survived{}{}"),
    ("{} из {}", "{} of {}"),
    ("К папке", "Back to folder"),
    ("Повернуть влево", "Rotate left"),
    ("Повернуть вправо", "Rotate right"),
    ("Рисовать", "Draw"),
    ("D. Кисть, фигуры, текст", "D. Brush, shapes, text"),
    ("Копировать", "Copy"),
    ("Ctrl+C. Файл можно вставить в папку, письмо или чат", "Ctrl+C. Paste the file into a folder, email or chat"),
    ("Показать в проводнике", "Show in Explorer"),
    ("Сведения о снимке", "Photo details"),
    ("Удалить в корзину", "Move to Recycle Bin"),
    ("Проверяю папку: {} из {}, исправлено: {}", "Checking folder: {} of {}, repaired: {}"),
    ("Стоп", "Stop"),
    ("Чиню…", "Repairing…"),
    ("Файл повреждён. Сохранить рядом исправленную копию, оригинал не меняется", "This file is damaged. Save a repaired copy next to it, the original stays as is"),
    ("Починить", "Repair"),
    ("Размер миниатюр", "Thumbnail size"),
    ("Читаю даты, осталось: {}", "Reading dates, left: {}"),
    ("Ищу фото, папок: {}", "Looking for photos, folders: {}"),
    ("Ищу фотографии…", "Looking for photos…"),
    ("Читаю даты съёмки…", "Reading dates taken…"),
    ("Ничего не найдено. Поиск идёт по именам файлов и папок и по дате съёмки.", "Nothing found. Search covers file and folder names and the date taken."),
    ("Пока нет фото со звёздочкой. Выберите фото и нажмите пробел.", "No starred photos yet. Select a photo and press Space."),
    ("Здесь нет фотографий. Выберите другую папку.", "No photos here. Choose another folder."),
    ("Настройки", "Settings"),
    ("Язык", "Language"),
    ("Продвинутое редактирование", "Advanced editing"),
    ("Слои, непрозрачность и файлы .ora для Krita. Когда выключено, рисование простое, как в Paint", "Layers, opacity and .ora files for Krita. When off, drawing is simple, like in Paint"),
    ("Готово", "Done"),
    ("Останется только изменённое фото, прежний файл уйдёт в корзину", "Only the edited photo stays, the previous file goes to the Recycle Bin"),
    ("Выделение", "Select"),
    ("S. Выделите и тяните: перенести, с Ctrl копировать. Ctrl+C, Ctrl+X, Ctrl+V, Delete", "S. Select, then drag to move, with Ctrl to copy. Ctrl+C, Ctrl+X, Ctrl+V, Delete"),
    ("Кисть", "Brush"),
    ("Ластик", "Eraser"),
    ("E. Стирает нарисованное, фото не трогает", "E. Erases the drawing, not the photo"),
    ("Заливка", "Fill"),
    ("G. Закрашивает место одного цвета, ползунок решает, насколько похожего", "G. Fills an area of one color, the slider sets how similar"),
    ("Пипетка", "Color picker"),
    ("I. Берёт цвет с фото", "I. Picks a color from the photo"),
    ("Линия", "Line"),
    ("L. С Shift ровно под 45°", "L. Hold Shift for 45° steps"),
    ("Стрелка", "Arrow"),
    ("A. С Shift ровно под 45°", "A. Hold Shift for 45° steps"),
    ("Прямоугольник", "Rectangle"),
    ("R. С Shift квадрат", "R. Hold Shift for a square"),
    ("Овал", "Ellipse"),
    ("O. С Shift круг", "O. Hold Shift for a circle"),
    ("Текст", "Text"),
    ("T. Щёлкните по фото и пишите", "T. Click the photo and type"),
    ("Размыть", "Blur"),
    ("U. Обведите лицо или номер", "U. Drag around a face or a number"),
    ("Красный", "Red"),
    ("Оранжевый", "Orange"),
    ("Жёлтый", "Yellow"),
    ("Зелёный", "Green"),
    ("Голубой", "Light blue"),
    ("Синий", "Blue"),
    ("Фиолетовый", "Purple"),
    ("Белый", "White"),
    ("Чёрный", "Black"),
    ("Слой {}", "Layer {}"),
    (" копия", " copy"),
    ("На этом слое здесь пусто. Чтобы взять кусок фото, выберите слой «Фото»", "This layer is empty here. To take part of the photo, choose the “Photo” layer"),
    ("ошибка в программе", "program error"),
    ("Группы и режимы наложения этого файла упрощены. Сохранится новый файл, этот не изменится", "Groups and blend modes in this file were simplified. A new file will be saved, this one stays as is"),
    ("файл изменился", "the file has changed"),
    ("Инструмент недоступен, фото не прочитано целиком: {}", "Tool unavailable, the photo could not be read in full: {}"),
    ("Этот слой скрыт. Включите его или выберите другой", "This layer is hidden. Show it or choose another one"),
    ("снимок не прочитан: {}", "photo not read: {}"),
    ("файл снимка изменился, пока вы рисовали", "the photo file changed while you were drawing"),
    ("не удалось сжать: {}", "could not compress: {}"),
    ("рисунок", "drawing"),
    ("слой «{}» не прочитан: {}", "layer “{}” not read: {}"),
    ("Фото", "Photo"),
    ("в файле .ora нет слоёв", "the .ora file has no layers"),
    ("Рисунок на фото", "Drawing on photo"),
    ("файл не обновлён: {}", "file not updated: {}"),
    ("копия", "copy"),
    ("слои", "layers"),
    ("Windows не убрала его в корзину", "Windows did not move it to the Recycle Bin"),
    ("Пометка не обновлена: {}", "Mark not updated: {}"),
    ("Сохранено: {}. Прежний файл в корзине", "Saved: {}. The previous file is in the Recycle Bin"),
    ("Сохранено: {}", "Saved: {}"),
    ("Оригинал не заменён: {}. Изменённое фото сохранено отдельно: {}", "Original not replaced: {}. The edited photo was saved separately: {}"),
    ("Рисунок не сохранён: {}", "Drawing not saved: {}"),
    ("Сохранить", "Save"),
    ("Сохраняю…", "Saving…"),
    ("Рисунок ещё не сохранён", "Drawing not saved yet"),
    ("Рисуйте прямо на фото", "Draw right on the photo"),
    ("Закончить", "Finish"),
    ("Отменить", "Undo"),
    ("Вернуть", "Redo"),
    ("Закрашивать фигуры", "Fill shapes"),
    ("Насколько похожие цвета заливать, клавиши [ и ]", "How similar the filled colors are, [ and ] keys"),
    ("Толщина линии и размер букв, клавиши [ и ]", "Line width and letter size, [ and ] keys"),
    ("Слои", "Layers"),
    ("Этот файл не открывается, рисовать не на чем", "This file does not open, there is nothing to draw on"),
    ("Открываю слои…", "Opening layers…"),
    ("Холст", "Canvas"),
    ("В буфере обмена нет картинки", "There is no picture on the clipboard"),
    ("Новый слой", "New layer"),
    ("Копия слоя", "Duplicate layer"),
    ("Поднять слой", "Move layer up"),
    ("Опустить слой", "Move layer down"),
    ("или перетащите строку", "or drag the row"),
    ("Объединить с нижним", "Merge down"),
    ("Удалить слой", "Delete layer"),
    ("Непрозрачность", "Opacity"),
    ("Скрыть слой", "Hide layer"),
    ("Показать слой", "Show layer"),
    ("Как сохранить рисунок?", "How to save the drawing?"),
    ("Готовым фото", "As a finished photo"),
    ("Рядом появится JPEG, слои сведены в один", "A JPEG appears next to it, layers merged into one"),
    ("Отдельной копией", "As a separate copy"),
    ("Рядом появится новое фото, оригинал не изменится", "A new photo appears next to it, the original stays as is"),
    ("Вместо оригинала", "Replace the original"),
    ("Со слоями", "With layers"),
    ("Обновить этот файл .ora", "Update this .ora file"),
    ("Файл .ora рядом: продолжить позже или открыть в Krita. Внутри и фото без рисунка", "An .ora file: continue later or open in Krita. Also holds the photo without the drawing"),
    ("Не сохранять", "Don't save"),
    ("Рисовать дальше", "Keep drawing"),
    ("Фигуры", "Shapes"),
    ("линия, стрелка, прямоугольник, овал", "line, arrow, rectangle, oval"),
    ("Прямоугольник и овал целиком, а не контуром", "Filled rectangle and oval, not just the outline"),
    ("Толщина", "Thickness"),
    ("Похожесть цвета", "Color similarity"),
    ("Как было", "Original"),
    ("держите кнопку или пробел", "hold the button or Space"),
    ("Свет и цвет", "Light and color"),
    ("Все фото", "All photos"),
    ("сейчас {}", "now {}"),
    ("Найдено", "Found"),
    ("Вид", "View"),
    ("порядок, размер миниатюр", "order, thumbnail size"),
    ("Порядок", "Order"),
    ("Слайд-шоу, на одно фото", "Slideshow, per photo"),
    ("Убрать звёздочку", "Remove star"),
    ("пробел", "Space"),
    ("Ещё", "More"),
    ("Открыть", "Open"),
    ("Скрыть", "Hide"),
    ("Файлы изменились, нажмите F5", "The files have changed, press F5"),
    ("От каждого набора одинаковых файлов один остаётся", "One of each set of identical files stays"),
    ("{} Мп, {}", "{} MP, {}"),
    ("Дубликаты", "Duplicates"),
    ("Одинаковые файлы и похожие снимки из всех папок", "Identical files and similar photos from all folders"),
    ("Одинаковые файлы", "Identical files"),
    ("Похожие снимки", "Similar photos"),
    ("Выбрать лишние копии", "Select extra copies"),
    ("Выберет одинаковые файлы, кроме одного из каждого набора. Похожие снимки не трогает", "Selects identical files except one of each set. Similar photos are left alone"),
    ("Сравниваю фото: {} из {}", "Comparing photos: {} of {}"),
    ("Ищу одинаковые и похожие снимки…", "Looking for identical and similar photos…"),
    ("Одинаковых и похожих снимков нет.", "No identical or similar photos."),
    ("Скопировано фото: {}. Вставьте их через Ctrl+V", "Photos copied: {}. Paste them with Ctrl+V"),
    ("Куда переместить фото", "Where to move the photos"),
    ("Куда скопировать фото", "Where to copy the photos"),
    ("Фото уже лежат в этой папке", "The photos are already in this folder"),
    ("прежние отметки не перенесены: {}", "old marks not carried over: {}"),
    ("Дождитесь конца переноса, потом закройте окно", "Wait until the transfer finishes, then close the window"),
    ("Перемещено фото: {}, папка «{}»", "Photos moved: {}, folder “{}”"),
    ("Скопировано фото: {}, папка «{}»", "Photos copied: {}, folder “{}”"),
    ("Перемещено фото: {} из {}", "Photos moved: {} of {}"),
    ("Скопировано фото: {} из {}", "Photos copied: {} of {}"),
    ("Выбрано фото: {}", "Photos selected: {}"),
    ("Снять выбор", "Clear selection"),
    ("Отметить звёздочкой", "Star"),
    ("Скопировать в папку", "Copy to folder"),
    ("Переместить в папку", "Move to folder"),
    ("Перемещаю…", "Moving…"),
    ("Копирую…", "Copying…"),
    ("Выбрать", "Select"),
    ("Папка с фото", "Photo folder"),
    ("В корзине фото: {} из {}. {}", "Photos in the bin: {} of {}. {}"),
    ("Править", "Edit"),
    ("E. Обрезка, горизонт, свет и цвет", "E. Crop, horizon, light and color"),
    ("Свободно", "Free"),
    ("Как снимок", "Original"),
    ("файл снимка изменился, пока его правили", "the photo file changed while you were editing"),
    ("правка", "edited"),
    ("Фото не сохранено: {}", "Photo not saved: {}"),
    ("Этот файл не открывается, править нечего", "This file does not open, there is nothing to edit"),
    ("Как сохранить фото?", "How to save the photo?"),
    ("Править дальше", "Keep editing"),
    ("Щёлкните, чтобы вернуть ноль", "Click to reset to zero"),
    ("Кадр", "Frame"),
    ("Ещё один щелчок ставит рамку на бок", "Click again to turn the frame sideways"),
    ("Горизонт", "Horizon"),
    ("Улучшить", "Enhance"),
    ("Подобрать свет по снимку. Потом можно поправить ползунками", "Set the light from the photo. You can fine-tune it with the sliders"),
    ("Яркость", "Brightness"),
    ("Контраст", "Contrast"),
    ("Тени", "Shadows"),
    ("Светлые места", "Highlights"),
    ("Цвет", "Color"),
    ("Теплота", "Warmth"),
    ("Оттенок", "Tint"),
    ("Насыщенность", "Saturation"),
    ("Сбросить всё", "Reset all"),
    ("Рамка обрезки", "Crop frame"),
    ("{} КБ", "{} KB"),
    ("{} МБ", "{} MB"),
    ("Файл", "File"),
    ("1/{} с", "1/{} s"),
    ("{} с", "{} s"),
    ("Камера", "Camera"),
    ("Объектив", "Lens"),
    ("Экспозиция", "Exposure"),
    (", как {} мм на плёнке", ", {} mm equivalent"),
    ("Фокусное расстояние", "Focal length"),
    ("{} мм{}", "{} mm{}"),
    ("Размер", "Dimensions"),
    ("{} × {}, {} Мп", "{} × {}, {} MP"),
    ("на этом диске нет корзины, файл оставлен на месте", "this drive has no Recycle Bin, the file was left in place"),
    ("Windows не удалила файл", "Windows did not delete the file"),
    ("файл занят или защищён (код {})", "the file is in use or protected (code {})"),
    ("Внутри не JPEG, а другой формат.", "This is not a JPEG inside but another format."),
    ("Такую редкую разновидность JPEG программа не проверяет.", "The program does not check this rare kind of JPEG."),
    ("Явных повреждений не найдено, копия не нужна.", "No obvious damage found, no copy needed."),
    ("Заголовок повреждён.", "The header is damaged."),
    (
        "Восстановить не удалось: данных снимка не осталось или нет целого JPEG с той же камеры в этой папке.",
        "Could not recover: no photo data is left, or this folder has no intact JPEG from the same camera.",
    ),
    ("снято ", "taken "),
    ("файл от ", "file from "),
    ("дата неизвестна", "date unknown"),
    ("Без даты", "No date"),
    (".picasa.ini не в UTF-8, файл не изменён", ".picasa.ini is not UTF-8, the file was not changed"),
    ("файл со слоями вышел бы больше 4 ГБ", "the layered file would exceed 4 GB"),
    ("файл .ora повреждён или это не .ora", "the .ora file is damaged or is not an .ora file"),
    ("в файле .ora нет или испорчено: {}", "missing or damaged in the .ora file: {}"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_translated() {
        let cyrillic = |s: &str| s.chars().any(|c| ('а'..='я').contains(&c) || ('А'..='Я').contains(&c));
        let table: HashMap<_, _> = EN.iter().copied().collect();
        assert_eq!(table.len(), EN.len(), "повторы в таблице");
        for (ru, en) in EN {
            assert!(!cyrillic(en) && ru.matches("{}").count() == en.matches("{}").count(), "{ru}: {en}");
        }
        let inner = ["WIC недоступен", " (починено", "запись", "с", "со", "по"];
        let mut used = vec![];
        for (file, code) in [
            ("main", include_str!("main.rs")), ("sketch", include_str!("sketch.rs")), ("image", include_str!("image.rs")), ("files", include_str!("files.rs")),
            ("repair", include_str!("repair.rs")), ("library", include_str!("library.rs")), ("edit", include_str!("edit.rs")), ("group", include_str!("group.rs")), ("twins", include_str!("twins.rs")), ("watch", include_str!("watch.rs")), ("shell", include_str!("shell.rs")), ("ora", include_str!("ora.rs")), ("look", include_str!("look.rs")),
            ("timeline", include_str!("timeline.rs")), ("progressive", include_str!("repair/progressive.rs")),
        ] {
            let code = code.split("#[cfg(test)]\nmod").next().unwrap().split("#[cfg(test)]\npub mod").next().unwrap();
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("[\"")) {
                let line = line.split(" // ").next().unwrap();
                let parts: Vec<_> = line.split('"').collect();
                for i in (1..parts.len()).step_by(2).filter(|&i| cyrillic(parts[i]) && !inner.contains(&parts[i])) {
                    let text = parts[i].replace("\\n", "\n");
                    assert!(table.contains_key(&text[..]), "{file}: нет перевода: {text}");
                    let listed = line.contains("const ") || line.trim_start().starts_with("(\"") || line.trim_start().starts_with("[(\"") || line.trim_start().starts_with("(Tool::");
                    assert!(listed || parts[i - 1].ends_with("tr(") || parts[i - 1].ends_with("tf!("), "{file}: мимо перевода: {text}");
                    used.push(text);
                }
            }
        }
        let lost: Vec<_> = EN.iter().map(|e| e.0).filter(|ru| !used.iter().any(|u| u == ru)).collect();
        assert!(lost.is_empty(), "лишнее в таблице: {lost:?}");
        assert_eq!(tf!("{} не удалён: {}", "a{}b", 5), "a{}b не удалён: 5");
        set(1);
        assert_eq!(tf!("{} не удалён: {}", "a{}b", 5), "a{}b not deleted: 5");
    }
}
