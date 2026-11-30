# Gram — Cross-Platform Telegram Fork + 24/7 Rust Sync Server

## Структура проекта

- `crates/gram-protocol` — общие модели событий (`ArchivedMessageEvent`, `VaultMediaRef`, `SyncResponse`).
- `crates/gram-sync-server` — 24/7 Rust-сервер (MTProto watcher на `grammers` + `axum` HTTP/WebSocket API + SQLite). Предназначен для self-hosted деплоя каждым пользователем на бесплатный хостинг (Render, Koyeb, Fly.io, Oracle Cloud).
- `crates/gram-core` — клиентская библиотека на Rust (`cdylib` + C ABI `gram_core.h`) для подключения к ПК-клиенту (`AyuGramDesktop`) и Android-клиенту (JNI в Фазе 2).
- `clients/desktop` — форк `AyuGramDesktop` (Фаза 1).

## Быстрый старт (Rust-сервер)

1. Установите Rust (`https://rustup.rs/`) или запустите Docker Desktop.
2. Скопируйте `.env.example` в `.env` и заполните `SYNC_AUTH_TOKEN`, `TG_API_ID`, `TG_API_HASH`.
3. Запуск тестов и сервера:
   ```powershell
   cargo test --workspace
   cargo run -p gram-sync-server
   ```
   Либо через Docker:
   ```powershell
   docker build -t gram-sync-server .
   docker run -p 8080:8080 --env-file .env gram-sync-server
   ```
