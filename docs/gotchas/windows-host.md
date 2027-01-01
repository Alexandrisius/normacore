# Ловушки хоста разработки (Windows + PowerShell + Docker)

- **Соседний проект `nodus` на этом ПК:** порты `3000–3100`, `4173`, `5173`, `5432`, `6379`, `9000–9001` заняты `nodus`. Для `normacore` разрешены только префикс `normacore_` и порты `84xx` / `15432` / `19000–19001`. Перед `docker compose up` проверяй `docker ps`.
- **Экранирование в PowerShell (`pwsh`) + `gh` CLI:** многострочные тела `gh issue` / `gh pr` передавай строго через `--body-file <file.md>` или verbatim here-string в одинарных кавычках `@' ... '@` (двойные кавычки съедают обратные кавычки `` ` `` и ломают `Closes #N`). Флаг `--add-assignee "@me"` всегда бери в кавычки, иначе `@me` парсится как splatting-переменная.
- **Удаление Git worktree на Windows (Git ≥ 2.54):** `git worktree remove` молча оставляет каталог-скелет с NTFS-junctions `pnpm`. После `git worktree remove <path>` и `git worktree prune` обязательно проверяй `Test-Path "<path>"`; если папка осталась — удаляй через `cmd /c rmdir /s /q "<полный-путь>"`.
- **Окончания строк (EOL):** все скрипты, конфиги `lefthook.yml`, `Dockerfile` и `.github/workflows/*.yml` обязаны иметь LF (обеспечивается `.gitattributes`), иначе ломаются внутри Linux-контейнеров.
- **Запрет `taskkill /IM` по имени процесса:** останавливай только конкретный свой PID — на хосте одновременно могут работать другие сессии и агенты.
