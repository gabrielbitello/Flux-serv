# 20 — Modo dev do painel (`fluxd dev-ui`)

**Status: ESCOPO FUTURO — desenho fechado em loop com o Gabriel (13–15/11/2026),
nada implementado ainda.** Dor de origem: iterar o painel custa build na VM +
deploy + restart a cada ajuste porque os assets são `include_str!` (embutidos
no binário, `panel/assets.rs`). O modo dev elimina isso sem tocar o `serve` de
produção.

## Decisões fechadas (loop 13–15/11)

1. **Roda só no PC** — assets lidos direto do repo Windows; a VM fica
   intocada (o deploy dela continua sendo o único caminho pra produção).
2. **Dado = snapshot congelado** do banco real (`flux dev snapshot`);
   leitura ao vivo via túnel fica para fatia futura com caso real.
3. **Config estilo arquivo de dev**: `tmp/dev-ui/config.toml` com **senha em
   texto** (hasheada a cada boot — argon2 ~100 ms), porta, db, assets,
   fixtures. `tmp/` já está no `.git/info/exclude` deste repo (nada vaza).
   Precedência: flag > toml > default. Sem toml/sem senha → gera senha
   aleatória e imprime no terminal com aviso.
4. **Livereload full reload via SSE** — o repo já tem o padrão duas vezes
   (`/api/dashboard/follow`, `/api/observe/follow`: `resposta_sse` +
   `unfold` + coalescing). Reload-on-reconnect para sobreviver a restart do
   cargo watch (`onerror` seta flag; `onopen` recarrega 1× — guard anti-loop).
5. **Fixtures de API**: `GET /api/*` (exceto `/follow`) serve
   `tmp/dev-ui/api/<caminho>.json` quando o arquivo existe — prototipa dado
   novo editando JSON em ~1 s; o Rust real só se compila quando o formato já
   estiver validado visualmente.
6. **`flux dev snapshot`** no CLI (ssh + `sqlite3 .backup` + scp; reusa
   `ssh_util.rs` e `nomes::VM_IP` — fonte única).
7. **Runner**: `cargo watch -x "run -p fluxd -- dev-ui"` (install 1×).

## Regra de tempos (alinhada com o Gabriel)

| Mudança | Onde | Tempo até aparecer |
|---|---|---|
| Layout / HTML da página | `shells/*.html` | ~1 s (disco + livereload) |
| Comportamento, gráficos, tabelas | `painel.js` | ~1 s |
| Visual | `estilo.css` | ~1 s |
| Dado novo prototipado | fixture JSON | ~1 s |
| Dado novo implementado de verdade | Rust | ~10–20 s hands-off (rebuild+restart automáticos; a página recarrega sozinha na reconexão SSE) |

O painel pós-rework é shell estática + JS consumindo JSON — trabalho visual
NUNCA toca Rust. Recompile é só para formato de dado novo já validado.

## Desenho técnico (mapeado no código real)

- **Subcomando `Cmd::DevUi`** (`main.rs`, padrão clap do `Serve`):
  `--toml` (default `tmp/dev-ui/config.toml`), `--port` (default **7425** —
  7421 prod, 7430 MCP), `--db`, `--assets` como overrides.
- **`pub async fn dev_ui(...)`** (`lib.rs`) — espelho enxuto do `serve`
  (`lib.rs:97-196`): REUSA `State::open(&db)` (snapshot é sqlite válido;
  migrations idempotentes), `AppState::new` com `docker=None` (leitura
  degrada pro SQLite honesto, `docker.rs:10`), `PanelAuth::with_hash_path`
  (hash temporário da senha — padrão `gate.rs:200-206`), `panel::build_panel`
  + merge do router de dev. **PULA**: os spawns de sweep/observe
  (`lib.rs:144,155` — os únicos 2 ciclos de fundo), os binds de
  router/API/MCP (o MCP binda `192.168.140.2` — quebraria no PC) e
  `garantir_token_leitura` (escreve `/srv/flux/secrets`). Bind único
  `127.0.0.1:porta` + `axum::serve` direto.
- **Assets de disco** (`panel/assets.rs`): `init_disco(dir)` seta
  `static DIR: OnceLock<Option<PathBuf>>` — **só o dev-ui chama**; o `serve`
  nem conhece o modo → produção intocada por construção. Handlers passam por
  um resolver `corpo(tipo)`: embutido = caminho atual (`resposta()`,
  `'static`, cache `immutable`); disco = `fs::read` (whitelist de nomes
  mantida — sem path traversal), `Cache-Control: no-cache`, corpo `Bytes`.
  `versao() -> String` (ÚNICO call-site: `shell()` em `panel/mod.rs:360`):
  modo disco = hash dos mtimes+tamanhos por request. `shell()` resolve a
  shell de `shells/<nome>.html` do disco e injeta
  `<script src="/dev/livereload.js" defer></script>` antes de `</body>` só
  no modo disco. Erro de leitura → `tracing::error!` + 500 com a mensagem
  real (sem fallback silencioso).
- **`panel/dev.rs` (novo)** — router de dev com estado próprio (closure,
  sem AppState), merge no dev_ui; `build_panel` intocado:
  - `GET /dev/livereload` — SSE no molde `resposta_sse` (`api_publica.rs:483-495`)
    + `unfold` + `tokio::select!`: tick de 1 s, fingerprint (mtimes+tamanhos
    de assets e fixtures) mudou → `data: reload\n\n`; ping 15 s.
  - `GET /dev/livereload.js` — snippet const com reload-on-reconnect,
    `no-cache`.
  - Middleware de fixtures: para `GET /api/*` que não termina em `/follow`,
    existe `<fixtures_dir>/<caminho>.json` (ex.: `/api/observe` →
    `api/observe.json`; `/api/projects/vippers` → `api/projects/vippers.json`;
    sanitização sem `..`) → serve o JSON com `no-cache` + log do hit; senão
    `next.run(req)`. SSE e non-GET nunca interceptados.
- **Auth SEMPRE ligada** (nunca `--sem-auth`); fail-closed honesto segue o
  padrão `panel_auth.rs:233-241`.
- **Sem Docker**: dashboard/projetos mostram o estado do snapshot com a fonte
  escrita na tela ("estado (sweep 60 s)"); ações devolvem 503 honesto.

## Limitações declaradas

- Dado congelado do momento do snapshot; SSE follow não empurra (nada muda
  na cópia). Ações agem na cópia — nada real.
- Sem sweep/observe no dev: métricas não acumulam; containers como o
  snapshot gravou.
- Fixtures: um arquivo por caminho (query string não distingue); `/follow`
  nunca interceptado.
- Recompile Rust é o piso da linguagem — hands-off via cargo watch, só para
  formato já validado por fixture.
- `--com-docker` e leitura ao vivo (proxy de leitura por túnel com o token
  de leitura, `eventos.token`): fatia futura com caso real.

## Fluxo de uso

```bash
cargo install cargo-watch        # 1×
flux dev snapshot                # 1× por sessão (dado fresco)
cargo watch -x "run -p fluxd -- dev-ui"   # fica rodando
# painel em http://127.0.0.1:7425 (senha do config.toml ou impressa no 1º boot)
```

## Testes de contrato (quando implementar)

Espelhar `assets_com_versao_e_cache_imutavel` (`panel/tests.rs:1832`) e o
harness tempdir (`:27-39`): modo disco → shells do disco com `?v=`, no-cache,
snippet injetado; modo embutido → NÃO injeta nem expõe `/dev/*`; shell
ausente → 500 com mensagem real; `versao()` muda com mtime; fixture existe →
conteúdo servido no lugar do handler; `/follow` nunca interceptado; toml com
chave desconhecida → recusado.
