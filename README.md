# screen-hud

Natywny HUD dla programisty na macOS, napisany w Rust. Skrót klawiszowy robi zrzut ekranu **prosto do RAM-u**, wysyła go do modelu z obsługą obrazu (lokalna Ollama albo dowolne API zgodne z OpenAI) i strumieniuje krótkie wyjaśnienie do przezroczystej nakładki — bez Alt-Taba, bez kopiowania i bez zabierania fokusu z edytora czy terminala.

Powstał na chwile, w których gapisz się w stack trace, gęstą dokumentację albo diagram, z którego nie da się zaznaczyć tekstu.

| Skrót | Działanie |
| :--- | :--- |
| `⌃⌥E` | Zrzut ekranu i wyjaśnienie (nowe wywołanie przerywa poprzednią odpowiedź) |
| `⌃⌥H` | Pokaż / ukryj HUD |
| `⌃⌥C` | Wyczyść HUD |

## Jak to działa
```
hotkey.rs ──HotkeyAction──▶ orkiestrator (tokio) ──spawn_blocking──▶ capture.rs
                               │   ▲                                  xcap → skalowanie → JPEG → base64
                               │   └──StreamEvent── llm.rs
                               │                    /chat/completions, stream=true, SSE
                               └──UiMsg + request_repaint──▶ overlay.rs
                                                            eframe/egui + natywna konfiguracja NSWindow
```

| Moduł | Rola |
| :--- | :--- |
| `hotkey.rs` | Globalne skróty (`global-hotkey`) przekazywane kanałem do runtime'u `tokio` |
| `capture.rs` | Główny monitor → RAM → skalowanie → JPEG → data URL, zero zapisu na dysk |
| `llm.rs` | Zapytanie wizyjne w formacie OpenAI, strumień SSE, oddzielenie tokenów „myślenia” od odpowiedzi |
| `overlay.rs` | Okno HUD i jego zachowanie na macOS |
| `main.rs` | Runtime i orkiestrator: nowe przechwycenie anuluje trwające zapytanie, a zerwane połączenie zatrzymuje generowanie po stronie modelu |

## Nakładka zachowuje się jak systemowy HUD
- **Przepuszcza kliknięcia** — `ignoresMouseEvents`, mysz trafia do aplikacji pod spodem.
- **Nie kradnie fokusu** — polityka aktywacji `Accessory` (brak ikony w Docku, aplikacja nigdy nie wychodzi na pierwszy plan), okno nigdy nie staje się kluczowe. Efekt jak `nonactivatingPanel`, bez podmiany klasy `NSWindow` winita w locie, która rozjechałaby jego pola.
- **Niewidoczna dla nagrywania ekranu** — `sharingType = .none`, więc HUD nie trafia do własnych zrzutów ani do udostępniania ekranu.
- Poziom okna `Status`, podąża za Spaces i wyświetla się nad aplikacjami pełnoekranowymi.
- Ukrywanie przez kanał alfa zamiast `orderOut`, żeby pętla UI działała także wtedy, gdy HUD jest niewidoczny.

## Start
```bash
git clone https://github.com/salmontts/screen-hud.git
cd screen-hud
ollama pull qwen2.5vl:7b    # dowolny model z obsługą obrazu
./run.sh                    # przy pierwszym starcie tworzy config.toml i buduje binarkę
```
Wymagania: macOS (testowane na Apple Silicon), Rust 1.88+, model wizyjny w Ollamie lub klucz do API zgodnego z OpenAI. Po zmianie kodu: `cargo build --release`. Po zmianie samego `config.toml` wystarczy restart.

## Uprawnienia macOS
Pierwszy zrzut wymaga uprawnienia **Nagrywanie ekranu** dla aplikacji, z której uruchamiasz binarkę (Terminal, iTerm, VS Code). Włącz ją w `Ustawienia systemowe > Prywatność i ochrona > Nagrywanie ekranu`, a potem zamknij terminal (`Cmd+Q`) i uruchom go ponownie — macOS stosuje uprawnienie dopiero po restarcie. Bez niego zamiast ekranu dostaniesz pusty pulpit.

## Konfiguracja
Wszystko siedzi w `config.toml` (ignorowany przez gita, szablon w `config.example.toml`): endpoint, model, klucz API (lub `api_key_env`), `system_prompt`, rozmiar zrzutu, skróty i wymiary HUD.

**Modele z „myśleniem” (qwen3.x i podobne)** najpierw strumieniują rozumowanie w osobnym polu `reasoning`, a HUD pokazuje wtedy `thinking… N chars`. Dwie pułapki:
- **`max_tokens` obejmuje też myślenie.** Ustawiony za nisko zostanie w całości zużyty na rozumowanie i odpowiedź wyjdzie pusta. Trzymaj go z zapasem — to tylko górny limit.
- Dla szybkości ustaw `reasoning_effort = "low"` lub `"none"`; w Qwen3 działa też dopisek `/no_think` w `user_prompt`.

## Plany
- zrzut monitora pod kursorem zamiast tylko głównego
- backend ScreenCaptureKit (API zrzutów z CoreGraphics jest przestarzałe)
- paczka `.app` z własnym uprawnieniem do nagrywania ekranu
- renderowanie markdownu w HUD i skrót kopiujący odpowiedź
- nakładki dla Linuksa i Windowsa (sam pipeline jest już wieloplatformowy)

## Pliki
- `src/` — moduły opisane wyżej
- `config.example.toml` — szablon konfiguracji
- `run.sh` — tworzy `config.toml`, buduje w razie potrzeby i uruchamia HUD (logi w `.hud-test/run.log`)

## Licencja
[MIT](LICENSE)
