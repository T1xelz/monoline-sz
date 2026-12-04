# Установка инструментов

Что нужно, чтобы собрать и запустить проект с нуля. Работает на Windows 10 и 11, x64.

## Одной командой

Из корня репозитория:

```powershell
winget configure -f .config/configuration.winget
```

Команда покажет список того, что поставит, и спросит подтверждение. Visual Studio
ставится с правами администратора, поэтому Windows покажет запрос UAC.
Уже установленное не переставляется.

После установки откройте **новый** терминал, чтобы подхватились пути (`PATH`).

Проверить, всё ли на месте, ничего не устанавливая:

```powershell
winget configure test -f .config/configuration.winget
```

## Если нет winget

winget входит в пакет «Установщик приложений» (App Installer). В Windows 11 он
уже есть, в Windows 10 его может не быть. Поставьте или обновите его из
[Microsoft Store](https://apps.microsoft.com/detail/9NBLGGH4NNS1) либо скачайте
`.msixbundle` со страницы [релизов winget](https://github.com/microsoft/winget-cli/releases).

## Если winget не работает

Обычно причина в отключённых службах: Центр обновления Windows (`wuauserv`),
фоновая передача файлов (`BITS`) и служба установки Microsoft Store
(`InstallService`). Включите их в PowerShell от имени администратора:

```powershell
foreach ($name in 'wuauserv', 'BITS', 'InstallService') {
    Set-Service $name -StartupType Manual
    Start-Service $name
}
```

Если winget запускается, но не находит пакеты, сбросьте его источники (тоже от
администратора):

```powershell
winget source reset --force
```

## Что ставится и зачем

Весь список — в [`.config/configuration.winget`](../.config/configuration.winget).

| Инструмент | Пакет winget | Зачем | Сайт |
|---|---|---|---|
| Git | `Git.Git` | история и ветки проекта, загрузка сторонних исходников | [git-scm.com](https://git-scm.com) |
| uv | `astral-sh.uv` | ставит Python нужной версии и Python-библиотеки | [astral-sh/uv](https://github.com/astral-sh/uv) |
| rustup | `Rustlang.Rustup` | ставит и обновляет Rust (`cargo`, `rustc`) | [rust-lang/rustup](https://github.com/rust-lang/rustup) |
| JDK 25 (Temurin) | `EclipseAdoptium.Temurin.25.JDK` | Java и Kotlin: деобфускация, ремаппинг | [adoptium.net](https://adoptium.net) |
| CMake | `Kitware.CMake` | описание сборки C++ | [cmake.org](https://cmake.org) |
| Ninja | `Ninja-build.Ninja` | быстрый запуск сборки C++, который CMake генерирует | [ninja-build/ninja](https://github.com/ninja-build/ninja) |
| Visual Studio 2026 Community + «Разработка классических приложений на C++» | `Microsoft.VisualStudio.Community` | компилятор MSVC и Windows SDK; нужны C++ и Rust (линкер) | [visualstudio.microsoft.com](https://visualstudio.microsoft.com) |
| Режим разработчика Windows | — (настройка Windows) | символьные ссылки без прав администратора; без них не собирается unicorn | [learn.microsoft.com](https://learn.microsoft.com/windows/apps/get-started/enable-your-device-for-development) |

## Версии языков

Версия каждого языка записана в файле в корне репозитория. Инструмент сам читает
его и скачивает нужную версию, вручную ставить ничего не надо.

| Язык | Файл | Кто читает | Когда скачивается |
|---|---|---|---|
| Rust (последний stable) | [`rust-toolchain.toml`](../rust-toolchain.toml) | rustup | при первом `cargo` в репозитории |
| Python 3.15 | [`.python-version`](../.python-version) | uv | при первом `uv sync` или `uv run` |
| Java 25 | пакет JDK 25 из списка выше | Gradle, Maven | уже установлен |

## Обновление

```powershell
winget upgrade --all   # системные инструменты, включая uv
rustup update          # Rust
```

Python обновляется сменой версии в `.python-version`.
