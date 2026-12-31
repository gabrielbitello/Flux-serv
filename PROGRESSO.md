# PROGRESSO — Flux

Diário de status do projeto. Entradas acumuladas por sessão, mais recente no topo.

## 30/12 (parte 2) — PR #4 mergeado e deployado; vigia de container caído (branch `fix/vigia-container-caido`, LOCAL)

**Fechamento do PR #4.** Mergeado por ordem do Gabriel (merge commit
`fc4a98e`, 21:16 UTC). O conserto do `flux_acordar` que estava só na branch
(`6452f32`) foi DEPLOYADO às 22:31 UTC, sob segunda autorização pontual dele:
binário `473d2029…` buildado do master mergeado, backup
`fluxd.bak-20261230-pr4`, 0 erros no journal após o restart, e a tool ao
vivo passou a responder `acordou: true` para o djm.

**Origem do vigia.** No mesmo dia o liquidsoap do djm caiu DUAS vezes
(20:23 e 21:11 UTC — exceção `Invalid_argument("option is None")` no encode
da saída HLS, exit 2) e ficou no chão ~20 min em cada, com o projeto
acordado. Em dev o fluxd força `restart: "no"` (o sono controla o ciclo,
`compose.rs:115`) e nada olhava um service que morre com o projeto de pé.
Levantei a proposta de um vigia e o Gabriel corteou, com razão: "não é meio
perigoso o vigia ficar religando algo que caiu sem saber o motivo?". Decisão
dele: **"2 mas vamos atrás da causa"** — regra estreita com teto E caça à
causa do crash.

**A regra (`crates/fluxd/src/vigia/caido.rs`).** Roda dentro do sweep do
sono (`sleep.rs::segue_acordado`, ponto único de chamada), DEPOIS da decisão
de sono do projeto e só enquanto ele segue acordado: o que o sono acabou de
parar nunca é religado, projeto dormindo nunca é tocado. Religa só o
container que (1) saiu com código de CRASH — nem 0, nem 143, nem 137; (2)
tinha pelo menos 30 s de pé (o que morre em segundos é tarefa, e tarefa que
falhou não se reexecuta às cegas — no Flux migrate e seed rodam por exec no
app, nem são container; e o limiar é curto de propósito: o sono de dev zera o
relógio do container a cada acordada, e a queda do rádio acontece nos
primeiros minutos de uso, então a primeira versão, com 5 min, deixaria escapar
a queda típica); (3) caiu há menos de 10 min; (4) tem
menos de 3 religamentos em 30 min — contados na própria tabela `events`, então
o teto sobrevive a restart do fluxd. No teto PARA e registra um `error` por
janela. 137 (SIGKILL: OOM, `docker kill`, ou `docker stop` em quem ignora
SIGTERM) nunca é religado — ganha um `warn` por queda. Escopo dos eventos:
`vigia-caido`.

**Verificação.** Trio verde COM engine de verdade (túnel SSH até o socket do
Docker da VM, `FLUX_DOCKER_URL=http://127.0.0.1:2375`): 7 testes unitários +
o teste de engine gated (`engine_vigia_religa_o_caido_e_para_no_teto`): o
que cai com código de crash volta 2×, no teto para com UM aviso, tarefa /
parada limpa / SIGKILL ficam no chão e o aviso de SIGKILL não se repete. A
suíte do workspace com engine passou 3× seguidas.

**Armadilhas (provadas, não presumidas).**
- **O teste de engine roda noutra máquina que a engine.** O `agora` vinha do
  relógio do Windows e o `FinishedAt` do Docker vem da VM — a VM está ~1,8 s
  À FRENTE (medido). `caiu` exige `fim <= agora`; o container que saiu há
  250 ms parecia ter caído "no futuro". Folga de 5 s só no helper de hora do
  TESTE; em produção fluxd e Docker dividem o relógio da VM.
- **Vida mínima de 1 s no teste é ruído.** Numa VM carregada, a tarefa dummy
  (`sh -c "exit 3"`) às vezes levava ≥ 1 s entre o Docker marcar o início e o
  `sh` sair — o 1º ciclo religava 2 (falhou 1 em 3 rodadas da suíte). Agora
  service de 6 s × vida mínima de 3 s, e a asserção lista QUEM foi religado.
- bollard 0.21: `container::Config` é privado — criação de container é
  `bollard::models::ContainerCreateBody`.
- A doc prometia que o 137 "só avisa" e o código só ignorava: um liquidsoap
  morto por OOM ficaria em silêncio no Flux. Fechado no mesmo commit.

**Estado.** Commitado só localmente na branch; publicar e deployar esperam
ordem dele.

## 30/12 — Rádio sob o Flux, ponta fluxd: `.env` como `--env-file`, túnel de websocket em qualquer path e a corrida sono × wake (`6d99415`, `e23d192`, `508421f`, `73f399a`, `6452f32`)

Origem: ao subir o djm pelo Flux (28/12) o rádio não funcionava inteiro.
Três buracos eram daqui, medidos na VM, e viraram a Fase 4 de um plano de 4
fases aprovado pelo Gabriel (as fases 1–3 foram no repo do djm): `.env`
lido vazio, websocket do Reverb com handshake 500 e containers parados
depois de acordar. Branch `fix/env-file-websocket-wake`, aberta da master
LOCAL (`a69a466` — leva os 3 commits ainda não publicados, escolha dele),
1 commit por escopo, trio verde antes de cada.

**1. `.env` do projeto como `--env-file` (`6d99415`).** O Compose resolve o
`.env` padrão pela pasta do PRIMEIRO `-f`. Com o compose em `docker/`
(layout herdado de template) toda `${...}` chegava vazia nos services:
stream-rs sem `APP_KEY` (403 no `/radio/live`), pi sem chave. Uma função só
de args base (`-p`, `--env-file`, `-f`) alimenta `render_config`,
`services_do`, `up` e `tunel_classificar` — este último renderizava o mesmo
`config` com interpolação diferente das outras três. A flag só entra quando
`<projeto>/.env` existe (arquivo ausente é erro do Compose; sem ele o engine
segue com a resolução padrão). 2 testes unitários.

**2. Túnel de upgrade em qualquer path (`e23d192`).** O `OnUpgrade` só era
retirado do pedido dentro do ramo do vite; qualquer outro websocket
(Reverb/Livewire em `/app/*`) caía no `forward` comum, que remove
`Connection`/`Upgrade` → handshake 500 e a página presa no polling (medido
28/12: 101 direto no reverb, 101 pelo Caddy do container, 500 pelo
roteador). `proxy::pede_upgrade` (pura, testada) decide túnel × forward
para todo path; sem `OnUpgrade` nas extensions o forward comum segue — o
router nunca devolve um 101 que não tunela.

**3. Corrida sono × wake (`508421f`).** Pedido chegando NO MEIO do sweep do
sono: o container sendo parado ainda consta `running`, o wake o pula e ele
sai dali a segundos com o projeto já marcado acordado (28/12: scheduler,
worker e pi ficaram parados, rádio mudo). E pior: o primeiro `start` que
falhava abortava o laço com `?` e os containers seguintes nem eram
tentados. Agora `DockerSource::wake` mantém a assinatura pública e um erro
por container não aborta os demais; `wake_com_confirmacao` é a entrada
ÚNICA do wake (página de espera, hold de API, painel): guarda os ids que
estavam rodando na listagem e, `CONFIRMACAO_WAKE_SECS` (90) depois, religa
só esses, e só se o app do projeto segue acordado. Container de tarefa que
termina sozinho (migrate, seed) nunca é religado; projeto que voltou a
dormir fica em paz. `create_dummy_container` passou a delegar a
`create_dummy_service` (o teste precisa de um 2º container no projeto).

**Verificação.** Trio verde antes de cada commit no workspace inteiro. O
teste de engine novo (`wake_no_meio_do_sono_e_religado_pela_confirmacao`)
rodou de verdade: túnel SSH até o socket do Docker da VM
(`FLUX_DOCKER_URL=http://127.0.0.1:2375`) — 2/2 em `docker_integration`, e
a suíte INTEIRA com engine passa (exit 0) depois do conserto abaixo.

**Armadilhas (provadas, não presumidas).**
- A primeira versão do teste falhava no engine real: o `sleep` do dummy
  `alpine` é PID 1 e ignora SIGTERM, cada `docker stop` esperava os 10 s de
  carência e a confirmação (3 s no teste) via o worker ainda "rodando".
  Código certo, teste errado: paradas sem carência (`t=0`).
- Teste gated sem engine "passa" vazio — só o engine real mostrou isso.
- CI da master está vermelha desde pelo menos 25/11 nos dois jobs.

**Fechado no portão (autorizado pelo Gabriel em 2026-12-30, commit
separado `73f399a`).** `panel::tests::com_engine_a_fonte_e_docker` falhava
COM engine também na master: procurava `docker (verdade)` no HTML da casca
do dashboard, que desde `86d6620` não carrega dado. Agora lê o snapshot da
`/api/dashboard` (sessão do painel + `x-forwarded-for`, como
`dashboard_shell_e_snapshot_sem_sync`) e confere `"fonte"`. Mesma intenção,
mesmo gate. Com isso o `test-engine` deixa de nascer vermelho por causa
antiga; o job `test` já ficava verde com o `38dc83c` local.

**Deploy (autorização pontual do Gabriel em 2026-12-30).** git archive da
branch (`4cc6793`) → `~/flux-src` → build release (40 s com cache) → backup
`/usr/local/bin/fluxd.bak-20261230-envfile-ws-wake` → swap → restart às
20:07:18 UTC; binário `7ca39a09…`; boot sem erro no journal. Rollback =
copiar o backup por cima do binário e reiniciar o serviço.

**Validação ao vivo no djm, depois do deploy (20:07–20:19 UTC).**
- Websocket: o registro de acesso do fluxd mostra
  `GET /app/djismagicjamkey … 101` pelo roteador (4 entre 20:08 e 20:17 —
  o navegador headless e dois aparelhos dele reatando sozinhos quando o
  Reverb voltou); no navegador, pusher `connected` no canal `radio`, sem
  handshake 500 e sem o aviso "Ligação instável".
- Corrida sono × wake, à mão e pelo caminho real: container do app parado
  às 20:13:59; pedido às 20:14:05 (página de espera, 200 em 127 ms; app
  religado 20:14:06.9); reverb e scheduler parados dentro da janela
  (20:14:07 / 20:14:17), imitando o sweep terminando; às 20:15:37 a
  confirmação religou os dois e registrou `djm: confirmação pós-wake
  religou 2 container(s) …`. O rádio não parou (stream, liquidsoap e
  librespot intocados — havia um cast do Spotify ao vivo durante o
  teste), nenhuma resposta ≥ 500 no projeto, zero aviso no journal.
- `--env-file`: `flux_acordar` (lease + up) rodou o comando real
  `docker compose -p flux-djm-dev --env-file /srv/flux/projects/djm/.env
  -f …/docker-compose.yml -f …/compose/djm-dev.override.yml up -d --build`;
  eventos `up aceito (202)` → 8 services → `subiu` em 3 s, nenhum
  container recriado (mesmo `StartedAt` nos 8); `flux doctor` verde em
  todos os itens.
- **Ocorrência NATURAL da corrida, ainda em 30/12:** às 20:46:30 o djm
  dormiu por ociosidade e o sweep parava os containers um a um; às
  20:46:45 um pedido de verdade (aparelho do Gabriel) chegou NO MEIO do
  sweep — o wake listou worker e scheduler como rodando e os pulou, o
  sweep os terminou de parar às 20:46:55; às 20:48:17 a confirmação religou
  os dois (`confirmação pós-wake religou 2 container(s)` + `1`). Sem o
  conserto seria o incidente de 28/12 de novo, na sessão dele.

**Publicação (ordem do Gabriel em 2026-12-30).** Branch publicada e PR #4
aberto contra a master; CI verde nos dois jobs (`test` 2m46s, `test-engine`
3m17s — a master estava vermelha desde ≥ 25/11). A aprovação formal não é
possível pela conta do autor (o GitHub recusa "approve your own pull
request"); o veredito da revisão delegada está em comentário no PR.
**Mergeado por ordem dele no mesmo dia — merge commit `fc4a98e` (21:16 UTC).**
O `master` LOCAL dele segue intocado em `a69a466`.

**Fechado no portão (autorizado pelo Gabriel em 2026-12-30, commit
`6452f32`).** `flux_acordar` devolvia `acordou: false` com o projeto de pé
(visto ao vivo no djm: `estado_final "awake"`, `acordou false`, e a dica
mandando esperar build frio). Os dois transportes da tool — HTTP no fluxd e
stdio no CLI — comparavam `dev_container_state` com `"running"`, rótulo do
Docker que a API nunca emite: o rótulo dela é `"awake"` (rodando E com o
health respondendo, `docker::estado_dev_rotulado`). Um predicado só no
`flux-common` (`dev_de_pe`) alimenta os dois, e a dica nomeia o rótulo que
espera.

**Seguem abertos (relatados, não tocados).**
- Motor do rádio do djm (liquidsoap) morreu às 20:23 UTC de 30/12 — exceção
  no encode da saída HLS quando o cast do Spotify secou — e ficou no chão
  com o projeto acordado: o fluxd força `restart: "no"` em dev (o sono
  controla o ciclo) e só religa container caído na janela da confirmação
  pós-wake. → FEITO no mesmo dia, na branch local
  `fix/vigia-container-caido` (entrada acima).
- Dois pedidos no mesmo instante do wake agendam duas confirmações (o evento
  sai em dobro; religar é idempotente) — ruído no registro, deduplicar se
  incomodar.
- Achados do lado do app (repo djm), fechados lá em 30/12 por ordem dele:
  reinício fantasma da saída em silêncio e a corrida no "cache zumbi" de
  `RadioState::syncOutput` (500 no `/radio/state`); `init: true` no
  scheduler (php como PID 1 ignorava SIGTERM — 10 s de carência por parada).

## 21/12 — `[db] extra_seeders`: o seed de dev puxa TODOS os seeders

Pedido do Gabriel: o `vippers-d` vivia sem dados porque o `CmsLocalSeeder`
(fixtures do CMS) não faz parte do `db:seed` padrão — cada `migrate:fresh`
da VM recriava o dev com o mínimo. Ele queria "passar argumentos" pelo flux
file para o migrate puxar tudo.

**Desenho.** Em vez de argumento cru anexado ao `db:seed`, a chave é uma
LISTA ordenada de seeders extras — `[db] extra_seeders` —, mesmo idioma do
`[sync] extra_ignore` (só acrescenta). Motivo verificado na fonte do
Laravel 12.x (`SeedCommand`, via `gh api`): `--class` é `VALUE_OPTIONAL` com
default `Database\Seeders\DatabaseSeeder` e o valor dado SUBSTITUI o root
seeder — um `--class=…CmsLocalSeeder` anexado ao seed padrão descartaria o
seed base, o oposto de "tudo". E o vippers tem 10 seeders em
`database/seeders/Local/`, então lista, não string.

**Entregue.**
- `flux-common/src/config.rs`: `DbSection::extra_seeders` — ordem declarada,
  entrada em branco descartada, classe fora do FQCN (letras, dígitos, `_`,
  `\`) é erro com a posição citada.
- `fluxd/src/migrations.rs`: `passos_seed` (pura: `db:seed --force` e depois
  um `--class='<classe>'` por extra) + `sembrar_dev` — fonte única do seed de
  dev; rebuild e `fresh_dev_forcado` executam a MESMA lista. O evento ganhou
  a marca `+N extra_seeders`, derivada da lista que rodou.
- `fluxd/src/panel/acoes.rs`: ação Seed do painel roda a mesma sequência
  (dev-only — prod já era barrado pela matriz prod ⊆ dev).
- Docs: `flux.toml.example` (o teste do template cobre a chave nova),
  `docs/configuration.md`, `docs/database.md` (a seção Seed foi reescrita;
  path stale `src/db.rs` → `src/migrations.rs`), `docs/getting-started.md`,
  linha R7 do `docs/status.md`.

**Mudança de comportamento DECLARADA.** `flux db fresh --seed` (e o
"Fresh + seed" do painel) deixou de ser um `migrate:fresh --force --seed`
único: agora é `migrate:fresh --force` + seed como exec separado, igual ao
rebuild — cada seeder com saída própria e exit checado diretamente.

**Armadilhas (provadas, não presumidas).**
1. `sh -c` come o `\` de classe sem aspas: com um `php` falso ecoando argv,
   `--class=Database\Seeders\Local\CmsLocalSeeder` chegou como
   `DatabaseSeedersLocalCmsLocalSeeder`; entre aspas simples chegou intacto.
   Por isso a classe vai entre `'…'` e é validada antes de qualquer exec.
2. Em string básica do TOML (`"…"`) a `\` é escape: `"Database\Seeders…"`
   nem parseia. Usar string literal (`'…'`) ou `\\`.
3. Chave nova exige binário novo DOS DOIS lados: o CLI também parseia o
   flux.toml com `deny_unknown_fields` — declarar `extra_seeders` com o CLI
   antigo quebra `flux` no projeto com "unknown field".

**Verificação.** TRIO verde antes de cada commit: `cargo fmt --check`,
`cargo clippy --workspace -- -D warnings` e `cargo test --workspace` (exit
0; 545 testes, 3 novos + 1 estendido; build de teste sem nenhum warning
depois das pendências abaixo). Commit `a7e3bc8` (master, sem push).

**Entregue em produção (mesma sessão, autorizado pelo Gabriel no modal).**
- Ordem que mordia, ao contrário: o `flux.toml` do vippers foi alterado
  ANTES dos binários e, comprovado, todo `flux` na pasta do projeto falhava
  com `unknown field extra_seeders` (`contexto.rs:63`). Watch, sync e o site
  seguem normais nessas horas — o `flux watch` não lê o toml.
- CLI: `cargo build --release -p flux-cli` → `target/release/flux.exe`, que
  é o que o shim `~/bin/flux` executa. As cópias de `~/.flux/bin` (watch,
  flux-vm, sentinela) NÃO foram tocadas — nenhuma delas precisa desta chave.
- fluxd: `git archive HEAD | ssh … "tar xf - -C ~/flux-src"` (sha sem `\r`
  bate com o HEAD), build 66 s no pin 1.92.0, backup
  `fluxd.bak-20261221-extra-seeders`, install + restart. O script do deploy
  faz ROLLBACK sozinho se o smoke falhar (3 s de `active` + painel 303, ou
  repõe o backup e reinicia): o restart corta a rota do zcode-api, então a
  sessão que deploya pode perder a própria conexão no pior caso. Smoke
  verde em 3 s, journal sem erro.
- Registro do toml novo: `POST /projects` direto (o que o `flux up` faz no
  passo [2/5]); hash `20366625e2d8` conferido no estado do fluxd.
- Fresh + seed: dump ANTES
  (`db-backups/vippers_dev-pre-fresh-20261221-extra-seeders.sql`, 3,5 MB,
  209 tabelas — o dev tinha 47 corridas, semeadas à mão por outra sessão),
  depois `POST /projects/vipers/fresh` `{env: dev, seed: true}`: **197 s**,
  200. Evento `RECONSTRUÍDO por comando (php artisan migrate:fresh --force;
  seed=true +1 extra_seeders)`. Saída em dois blocos de seed: `migrate:fresh`
  (drop 11 s; 527 migrations, contra 521 antes), `db:seed`
  padrão com 27 seeders (1 em `Local/`), `--class=CmsLocalSeeder` com 13
  seeders de `Local/` (RideDashboard, SchedulerAgenda, SchedulerDrivers…).
  Depois: 47 corridas, 7 clientes, 7 usuários — idêntico ao antes, agora
  reproduzido do zero pela pipeline. `/up` e `/cms/login` 200 em seguida.

**Bug latente achado (NÃO corrigido — anterior a esta feature):** o CLI
chama `POST /projects/{name}/fresh` e `POST /projects/{name}/schema` pelo
`call` padrão, teto de **30 s** (`flux-cli/src/api.rs:24`, `:685`, `:936`). O
fresh levou 197 s; um rebuild disparado dentro do `flux up` (migration
mutada) cai no mesmo teto. Estourado, o CLI fecha a conexão com o pipeline
no meio. Por isso o fresh desta sessão foi disparado por cliente próprio
(script python descartável: mesmo endpoint e token, teto de 900 s), e não
pelo `flux db fresh`. Correção natural: teto próprio para `fresh` e
`schema`, como o `EXEC_TIMEOUT` do `exec` — pedido separado.

**Pendências fechadas (autorização "pode fazer tudo").**
- `flux.toml.example`: `seed_on_rebuild` default `true` (código e spec
  concordam) e `rebuild_policy = auto` descrito certo (rebuild só com
  migration APLICADA mutada; migration nova migra incremental).
- `docs/getting-started.md`: banco dev novo não é rebuild — só migra. A
  spec 05 (linhas 136, 147 e 200) diz o mesmo que o código; a doc é que
  estava errada, e foi corrigida. O comportamento não mudou.
- Skill do plugin: lista de `[db]` corrigida (saiu `image_guard`, que não
  existe no struct; entraram `image`, `expose` e `extra_seeders`) +
  changelog de 21/12.
- Warnings do build de teste: `dot` e `badge_level` apagados de
  `panel/formato.rs` (zero referências no workspace; órfãos desde o rework
  do dashboard) junto com o import de `ContainerState`; ponto-e-vírgula
  sobrando depois da fn aninhada em `panel/tests.rs`.

**Seguem abertos (relatados).**
- `flux db seed` no CLI é stub (o do painel é o real). A tabela de comandos
  de `docs/database.md` ainda diz que `db status` é stub — é real.
- Depois de um fresh a trilha de migrations do fluxd fica vazia por design:
  o próximo `flux up` roda `migrate` (sem trabalho) e regrava os hashes.
- No vippers, `Local\PressMentionSeeder` roda nos dois blocos (chamado pelo
  `DatabaseSeeder` e pela cadeia do `CmsLocalSeeder`). Inofensivo enquanto
  idempotente; é decisão do repo do vippers.

## 23/11 noite — Martelada do vippers: causa raiz provada + bug morto do vigia-causa consertado

O Gabriel reportou que o engenho de auto-fix (16/11) "não arruma e não dá rate
limit". Duas camadas de resposta, ambas com prova:

**A martelada em si não era dev server doente — era o LOOP DA SESSÃO EM
ARQUIVO.** Cadeia provada com teste A/B na mesma janela de 15s (probe
`fs.watch` no container + canário ws pelo host público): `SESSION_DRIVER=file`
reescreve `storage/framework/sessions/<id>` a cada request/poll Livewire
(~2s); o arquivo não é gitignored, o scanner do Tailwind v4 (varre `**/*` da
raiz) tem ele em `scannedFiles`; cada escrita dispara o `hotUpdate` do
`@tailwindcss/vite`, que broadcasta `{type:"full-reload"}` BARE (sem path,
sem log — sender achado por eliminação de todos os outros senders do
node_modules); todo browser aberto recarrega → reescreve → loop. Servidor
saudável (vite limpo, zero erro Laravel, zero `upstream falhou`), ws ESTÁVEL
(canário `tmp/ws-lifetime-test.ps1` com subprotocolo `vite-hmr`: 45s aberto,
zero corte). Túnel/cloudflared/BFM inocentes desta classe. Acende quando o
vite sobe com browser aberto no CMS de dev (todo wake); morre quando fecha o
último tab; 3 episódios só em 23/11 (05:32 e 17:28 = browser do próprio
Gabriel; 01:04→ do cliente, 74→94 req/min por 25 min). Fix real é no repo do
VIPPERS (proposto, aguardando ok): `vite.config.js:59` acrescentar
`'/storage/'` ao watch ignored — reiniciar live NÃO curaria (reaquece no
primeiro poll). `SESSION_DRIVER=database` é o plano B.

**O classificador do vigia estava MORTO desde o deploy.** Zero eventos
`vigia-causa` em 7 dias: `projeto_dominante_do_ip` mapeava host→projeto pela
tabela `project_hosts`, que só guarda hosts custom de `[domains]` — o host
derivado `{projeto}-d.…` nunca entra lá (tabela VAZIA em produção), e o
`diagnosticar` desistia em silêncio em todo incidente. Os testes mascaravam
porque o setup registrava o host derivado manualmente — setup mentiu sobre a
produção. Fix: o classificador lê a coluna `projeto` que o router já estampa
em cada access (events v8) — fonte única. `crates/fluxd/src/vigia/causa.rs`;
TRIO verde (553 tests). Gaps deixados abertos para decisão do Gabriel:
`hot-orfao` quase inalcançável (cooldown 900s vs janela do órfão 240s) e rate
limit por IP (a borda é 120/min + burst 100 por HOST — a martelada de 74-94/min
em bursts nunca esvazia o bucket; enforcement no limiar do vigia seria design
novo, bucket por host deixa 1 abusador 429ar o host inteiro).

**EXECUTADO com ok do Gabriel (23/11 ~23h local):** fix do storm aplicado no
OVERLAY do vippers (`.flux/overlays/vite.config.js` — o `vite.config.js` da VM
é overlay gitignored com extra_ignore na sync, não o arquivo do repo; editar o
repo não muda o runtime) + ciclo `flux live off` → `on` → `up`. O vite detectou
a mudança de config e reiniciou in-place (02:07:47Z). Storm MORTO provado:
cadência do cliente caiu de ~13 loads/min para 2 req/min (só polls Livewire),
zero page loads, canário ws recebe connected e NENHUM full-reload. Deploy do
fluxd `4a1ad99` na VM: git archive → ~/flux-src → build release 1m43s → backup
`/usr/local/bin/fluxd.bak-20261123-causa-fix` → swap → restart. Smoke: vigia
ciclando (18s), 0 erro no journal, 18 events/2min, vippers-d 200 via caminho
público (1,35s), painel 303. Pendente de decisão: reestruturação do live mode
(`.zcode/plans/live-mode-reestruturacao.md`, material pra IA externa) e
histórico de bugs (`.zcode/plans/historico-bugs-live-estrutura-flux.md`).


## 23/11 — VM um dia fora após restart do PC: cura do `aborted-saved` + sentinela de desligamento (`a1f09f2`, `bfecb12`, `f26044f`)

O Gabriel reiniciou o Windows pelo menu Iniciar em 22/11 (16:36) e a VM só
voltou em 23/11 (18:32). A premissa — "o Windows derrubou a VM suja" — era
errada; a prova está nos logs do VirtualBox:

- **O Windows salvou a VM direitinho.** O frontend headless recebe
  `WM_ENDSESSION` e salva o estado em 5 s (699 MB → `Saved`,
  `VBox.log.1:8156-8170`).
- **Quem quebrou foi o RESTORE.** No logon seguinte o autostart rodou
  `flux vm start` → `VERR_SSM_LOAD_CONFIG_MISMATCH` no `virtio-scsi`
  (`uVirtqSelect=5 cQueues=4`, `VBox.log:1448-1450`) → `AbortedSaved`. Bug do
  VirtualBox 7.2.x: `VirtioCore.cpp:2910` idêntico em v7.2.20, v7.2.22 e
  `main` (fonte conferida no repo oficial).
- **O CLI não conhecia `aborted-saved`** e recusou; a mensagem mandava rodar
  `stop --forcar`, que chama `controlvm poweroff` e exige VM rodando. O erro
  do autostart saía com a causa VAZIA: o VBoxManage escreve no stdout e o CLI
  só imprimia stderr.

**Recovery (autorizado):** `VBoxManage discardstate Flux` + `flux vm start`.
Guest voltou com dois journals marcados "uncleanly shut down", sem erro de
ext4; fluxd/docker/caddy/sshd ativos, `healthz=200`.

**Entregue (decisões do Gabriel: cura + sentinela, sem janela, via policy):**
- `a1f09f2` — `vm.rs` → `vm/mod.rs`, movimento verbatim.
- `bfecb12` — cura: `start` descarta estado que não restaura e liga fria
  sozinho (entrada já em `aborted-saved` e restore quebrado no meio, uma
  tentativa fria); `stop --forcar` usa `discardstate` em estado salvo; `stop`
  passa a esperar os 120 s reais (eram 20 s com mensagem de 120 — pode
  explicar o "ACPI pendurou" de 20/11); todo VBoxManage com teto
  (`rodar_com_teto`) e causa nunca vazia.
- `f26044f` — sentinela: `flux vm start` arma um residente
  (`.flux\bin\flux-sentinela.exe`, nunca de `target\release`) que no
  `WM_QUERYENDSESSION` desliga a VM por ACPI antes de liberar o Windows.
  Nunca cancela, libera em ~1 s sem VM no ar, teto duro de 120 s, log em
  `%USERPROFILE%\.flux\vm-sentinela.log`. `flux vm status` mostra sentinela e
  policy. `windows-sys` só no target Windows (já estava no lock, zero pacote
  novo); primeiro `unsafe` do repo, confinado a `sentinela.rs`.

**Provas:**
- TRIO verde em cada commit (fmt, clippy -D warnings, 542 testes). O CI é
  Linux: a forma não-Windows foi conferida num crate de rascunho com cfg
  reescrito (clippy --all-targets limpo, 14 testes).
- Armar real: `flux-sentinela.exe` vivo, status armada, segundo `start` reusa
  a instância; sobrevive à task `FluxVMAutostart` (disparada na mão: task
  terminou em ~4 s, sentinela viva 15 s depois).
- **Teste sem reiniciar** (`WM_QUERYENDSESSION` postado à janela): log
  "Windows pedindo para encerrar a sessão" 19:13:10 → "VM desligada limpa
  (5s)" 19:13:15; `VMState="poweroff"`; journal do boot anterior termina em
  "Reached target poweroff.target" + "Syncing filesystems"; boot seguinte
  com ZERO journal sujo; `VBox.log` do run termina em `PoweredOff` (não
  `Saved`).
- Deploy: `target\release` e `.flux\bin\flux-vm.exe` (backup
  `flux-vm.bak-20261123.exe`).

**Bugs meus que os testes pegaram antes de commitar:** `start` com a VM já
ligada imprimia a linha de boot; `set_len` em arquivo aberto só em append é
recusado no Windows; átomo da classe como TÍTULO da janela dá segfault no
user32 (título tem que ser string).

**Pendente do Gabriel:** policy `AllowBlockingAppsAtShutdown=1` (terminal
admin; sem ela o Windows mata a sentinela aos 5 s) e o restart real de
aceitação. O manual online da Oracle não abriu nesta sessão; o comportamento
do `discardstate`/`controlvm poweroff` veio da fonte do repo oficial.

**Achados incidentais (não mexi):**
- `cargo clippy --workspace --all-targets -- -D warnings` falha no HEAD por
  3 lints pré-existentes em `fluxd/src/panel/` (`tests.rs:1990`,
  `formato.rs:130` e `:142`). O TRIO do AGENTS.md não usa `--all-targets`;
  o CI usa, então deve ficar vermelho no próximo push (inferência: rodei no
  Windows, o CI é Linux).
- Teste instável em `fluxd`: `events.rs:391`
  (`evento_gravado_vira_broadcast_com_id_e_verdade_do_banco`) falhou 1 vez
  em 7 rodadas da suíte completa.
- `.sav` órfão de 1 GB de 31/10 em `E:\flux\vms\Flux\Snapshots`.

## 16/11 — Dois loops de reload no dia: causa raiz de CADA um + fix + vigia que diagnostica e remedia (`9c37ebb`, `90d3668`)

O dia teve os dois casos na mesma dor, causas DIFERENTES:

- **05:31 (manhã)** — churn do túnel cloudflared do PC logo após o wake:
  ws do HMR conecta (101) e é cortado em 2–4 s por ~47 s, cliente Vite
  reloada (assinatura no SQLite: 304 dos mesmos 4 assets + 101 novo com
  backoff). Auto-resolve sozinho; a teoria "WARP corta ws" das recorrências
  antigas está MORTA (cliente WARP nem existe no PC) e o BFM (ligado no dia)
  foi ABSOLVIDO com a zona inspecionada via API. Memória do projeto guarda
  o caso inteiro (`flux-loop-pos-wake-churn-tunel-16-11`).
- **17:26 (tarde)** — **duplo spawn do religar, bug real**: dois eventos
  "disparando live server" no MESMO segundo no wake (prova nos eventos),
  dois vites vivos (o extra na 5174 fora do roteamento), dança de ws por
  ~2 min. O extra morreu na mão; o extra matou o incidente, o código matou
  a CAUSA.

**Fix da corrida (`9c37ebb`)**: a trava `LIVE_REDISPATCH` só cobria o
religar (o `up` entrava por fora) e não cobria a janela de materialização —
o segundo caminho via "sem hot + sem porta" no meio do boot do primeiro e
disparava o segundo `npm run dev`. Agora: trava DENTRO de
`subir_live_se_configurado` (cobre up/wake/painel; mutex não reentrante
proibiu travar duas vezes) + `esperar_live_materializar` (hot+porta por até
20 s, evento de materialização, warn honesto no teto — "iniciado" deixou de
mentir).

**Vigia que diagnostica e remedia (`90d3668`, fatias 1+2 aprovadas pelo
Gabriel)**: junto de cada alerta de ws/martelada, evento `vigia-causa` com
a CAUSA classificada e a prova no texto (vite-duplicado / loop-pos-wake /
hot-orfao / desconhecida+stats). Causa remediable persistindo ≥5 min com
anomalia ainda ativa ganha **auto-remediação** (reiniciar live: mata todo
vite do container, sobe UM). Loop-pós-wake e desconhecida NUNCA remediam.
Toggle: settings `vigia_auto_fix|{projeto}`=off (padrão ligado; desvio
declarado da spec que previa chave no flux.toml). `vigia.rs` virou diretório
(`vigia/mod.rs`, movimento verbatim) + `vigia/causa.rs` novo (9 testes).
Fatia 3 (dossiê forense + canário borda×LAN do PC) fica documentada na spec
`.zcode/plans/vigia-diagnostico-auto-fix.md`.

Deploy: `fluxd.bak-20261116-vigia-causa`, serviço ativo, vigia ciclando,
site 200. TRIO verde (531 testes). O rename de `vigia.rs` entrou verbatim
no commit do fix (já estava staged pelo `git mv` — declarado).

## 15/11 — Fix dos eixos dos gráficos (`1b688e1`) + spec do dev-ui fechada em loop

Dois achados ao vivo de 13/11 com prints do Gabriel, correção só de
`painel.js` (`1b688e1`, deploy `fluxd.bak-20261115-fix-graficos`):

- **Eixo em 1970/"30 segundos"**: a série do observe chega em SEGUNDOS
  (`observe.rs` devolve ts cru do `metrics_1min`) e o JS montava `x` sem
  converter — Chart.js espera ms. Os picos já convertiam (`*1000`) e
  ficavam inconsistentes com a série no mesmo gráfico. `*1000` nos 3
  mapeamentos (série, mini-curvas; picos já estavam certos).
- **"Faltando no final"**: todos os `scales.x` eram linear SEM min/max — o
  Chart.js estica a escala aos limites "bonitos" da grade: janela de 24h
  virava eixo de ~2 dias com vazio nas duas pontas. Eixo agora pinado na
  extensão dos dados (série + picos; mini-curvas com a própria série). A
  curva do dashboard REUTILIZA a instância Chart (guard de 03/11), então o
  pin vai também no update path via `Object.assign`.

Deploy: fonte via `git archive HEAD` → `~/flux-src` na VM (descoberta:
`~/flux-build` é fóssil da era pré-refatoração — o fluxo real de deploy usa
`flux-src`), build release com o pin 1.92.0 (instalada na VM), backup
`fluxd.bak-20261115-fix-graficos` + mv + restart; smoke provou o asset novo
servido (3× `t * 1000`) com `immutable` e doctor verde.

Contexto: NEM morto desde 13/11 (toggle verificado no boot novo, 0 stalls em
2 dias de VT-x — correção de crença registrada: vendor KVM no lscpu NÃO é
assinatura de NEM); vippers dormiu ~20h e o painel inteiro ficou flat por
design (era o único produtor de dados vivos). Também na sessão: **spec do
dev-ui fechada em loop com o Gabriel** (`doc-old/specs/20-dev-ui.md`) — modo
dev do painel no PC com assets de disco, snapshot congelado, fixtures de API
e livereload SSE (escopo futuro, nada implementado; decisões: PC-only,
`tmp/dev-ui/config.toml` com senha em texto, reload full, porta 7425,
`flux dev snapshot` no CLI, cargo watch como runner).

## 10/11 — Degradação da VM: CAUSA RAIZ ACHADA (VBS religado → modo NEM) + captcha diz a verdade (`fda4ae4`)

Gabriel não conseguia entrar no PAINEL (não no gate): ~20 tentativas
00:07–00:24 locais, `POST /login 303 → /login?erro=captcha`, e o events
provava `login recusado: turnstile (captcha indisponível)` ×2 — o mesmo
mecanismo de 04/11, desta vez com a causa de fundo FECHADA:

- **Journal da VM é PERSISTENTE** (desmente a crença de "volátil":
  `/var/log/journal`, 283,9M/4G — os stalls do boot degradado estão
  gravados). Congelamentos PROVADOS da VM inteira: 191 s e 175 s
  (`clocksource: Long readout interval` + `rcu_preempt kthread starved` +
  `TSC doesn't count with P0 frequency` = perda de timer). Densidade por
  boot: era VT-x (boot -6, 13 dias) = 31 linhas `rcu:` (quase só banner);
  era NEM (boot -4, 1,5 dia) = 168.
- **A virada:** Kernel-Boot event 153 — boot de 14/10 = "políticas: 0" (VBS
  off); boot de 31/10 21:06 = "**VBS Enabled**". O hypervisor do Windows
  voltou entre 14/10 e 31/10 (HVCI segue 0 no registro — outra política
  religou o VBS; quem foi, aberto). O reboot de 31/10 matou o boot -6 da VM
  às 21:04 (hora exata) e desde 02/11 a VM roda em **NEM** (VBox.log:
  `HMR3Init: Attempting fall back to NEM: AMD-V is not available`;
  `HypervisorPresent=True`) — o modo "snail" de 13/10. NEM virtualiza timer
  mal → perda de interrupção → RCU stalls → processos pendurados em syscall
  (journald/dockerd morrem, fluxd sobrevive): a sequência dos 4 incidentes
  (02-03/11, 06/11, 10/11). Fix (toggle VBS + reboot do host) pendente de ok.
- **Episódio:** recovery playbook re-provado (~09:50 local); dano colateral
  no PC = 65 ssh.exe zumbis (ticks de 5 min pendurados desde 03:09 UTC) +
  watch wedged — mortos, guard regenerou; canal siteverify provado pós-boot
  (`invalid-input-secret` em 64 ms pela ponte :2016). Deploy do a48be9b já
  tinha sido feito por outra sessão 09/11 23:01 (`fluxd.bak-20261109-confiar`)
  — pendência de 06/11 fechada sem ação desta sessão.

**Feature (`fda4ae4`):** recusa de captcha distingue indisponível de
inválido. `VereditoTurnstile::Invalido` virou `String` e carrega os
`error-codes` oficiais da CF (`timeout-or-duplicate`, `invalid-input-response`…)
até a resposta: o event do gate ganha o motivo real (antes: "captcha
incorreta" genérico — o motivo rico morria no chamada), painel redireciona
com flag própria `captcha_indisponivel` e a página do desafio rende frase
fechada própria ("captcha indisponível — problema no servidor"). TRIO verde
(497 testes no workspace). Deploy do fluxd pendente de ok.

**Deploy do `fda4ae4` PROVADO ao vivo** (ok do Gabriel): build na VM
(`/home/flux/flux-src`, base a48be9b + os 3 arquivos, rustc 1.99), backup
`fluxd.bak-20261110-captcha`, `mv` + restart; smoke: POST /login sem token →
303 `erro=captcha` e o events loga o motivo rico novo — "login recusado:
turnstile (captcha inválido (missing-input-response))".

**Autostart + `flux vm` reais (`26151d3`):** CLI ganha `flux vm
status|start|stop [--forcar]` — fonte única do ciclo de energia (VBoxManage
nunca mais na mão; constantes `VBOXMANAGE`/`VM_NOME` em `comandos/vm.rs`).
Task `FluxVMAutostart` do logon (+90 s) chama `.flux\bin\flux-vm.exe vm start`
(cópia do release — o `flux.exe` de `.flux\bin` é o do watch, locked em
execução; ATUALIZAR a cópia após rebuild do CLI), idempotente, PROVADA ao
vivo: run manual → LastTaskResult=0 + log "já no ar". stop = graceful ACPI
com teto 120 s; corte seco (playbook de recovery) só com `--forcar`. Skill do
plugin atualizada (fonte + cache): ciclo diário, stubs restantes, aviso
NEM/VBS, playbook de VM wedged. Fix do VBS segue pendente do reboot do host
(`toggle-hypervisor-off.ps1`).

**Merge `agente/03-11` → master (`03b260f`, ordem do Gabriel — "lá tá a
versão nova, mas incompleta"):** auto-merge LIMPO, zero conflito textual (os
lados tocaram regiões distintas); semântica conferida no TRIO: fmt + clippy
`-D warnings` + **520 testes** (345 no fluxd, +22 do branch), 0 falhas. A
assinatura v8 do `events::access` (struct `Acesso`) prevalece nos 5 pontos do
gate; a lógica do veredito rico (`Invalido(String)`, `frase_do_erro`, flag
`captcha_indisponivel`) sobreviveu dentro dela. O branch traz doctor neutro,
vigia /api, contratos API (ip/host/`meu_ip`), cliente do painel rework
(Chart.js/SSE ≥300 ms), live com INTENÇÃO, `/projetos`, `/events` ×N 30 min e
o fix do bug de SQL `'\'`. **PENDENTE: deploy do merge na VM — o fluxd no ar
segue `fda4ae4` (painel VELHO desde 09/11 23:01, quando o deploy do confiar
sobrescreveu os deploys do rework sem merge).** Worktree
`.worktree/agente-03-11` fica no branch como arquivo.

## 04–06/11 — Gate: caso das falhas de Turnstile FECHADO por medição + `flux gate confiar <ip>` (`a48be9b`)

O Gabriel colou um 401 do console (`challenges.cloudflare.com/…/pat/…`) e
pediu diagnóstico antes de qualquer edição. Provas (04/11): o 401 é o fluxo de
Private Access Token da CF — resposta ESPERADA e documentada, noise de console;
o real eram 6 falhas de "captcha incorreta" no gate do `vippers-d`
(138.118.171.216, 17:20–17:37 UTC). Em 06/11 ele confirmou que o widget
COMPLETAVA no browser e o gate recusava — recusa era server-side.

Fechado por medição com token REAL (Playwright extraiu do widget vivo na
página do desafio): par site/secret VÁLIDO desde 24/10 (evento "Turnstile
configurado" = 24/10 07:56, nunca reconfigurado); a CF **NÃO reforça
`remoteip`** (token passou com remoteip divergente e sem o parâmetro — os
relatos da comunidade não se aplicam aqui); e a testemunha que nomeou a causa:
o PAINEL valida Turnstile com o mesmo código (`panel/mod.rs:216-234`) e loga
o MOTIVO — 17:37 recusou 3× "captcha **indisponível**" (rede/timeout no canal
siteverify) no mesmo minuto das falhas do gate → canal instável na VM que já
degradava (RCU stall; o sshd morreu de novo em 06/11 — recovery
`poweroff`+start com ok dele, perda zero, 3ª vez em 4 dias). Na memória:
painel recusa login com "captcha inválido" intermitente desde 03/11,
compatível com token expirado (>5 min entre load e submit) — hipótese não
provada. Pendências de ok (NADA editado): gate logar o motivo real do
siteverify (como o painel já faz); `data-cfasync=false` no api.js do desafio.

Feature nova (pedido do dia; no chat do vippers havia unban, confiar não
tinha): **`flux gate confiar <ip>`** — confia 30 dias sem passar pelo
desafio; um comando faz upsert de confiança + zera tentativas + REMOVE o ban
(o ban vence a confiança em `estado_ip`, então confiar sem desbanir não
solta IP banido). API `POST /gate/confiar` (token; 422 em IP vazio —
`confiar("")` gravaria linha vazia); CLI global espelhando unban/revogar.
TRIO verde (492 testes). Deploy do fluxd + rebuild do CLI pendentes do ok.

## 31/10–02/11 — PAINEL NOVO: API+SSE+Alpine — 10 fatias commitadas, escopo fechado em 13 rodadas de pergunta (`377fada`…`26570db`)

A dor que abriu: detalhe expandido do /events fechava sozinho (fix `377fada`).
O Gabriel pediu loop de perguntas até ele parar; 13 rodadas fecharam escopo
(saved em memória: painel-api-sse-escopo-31-10.md) e a implementação correu
em fatias, TRIO verde escopado `-p fluxd` por fatia:

- **0** estilo.css (style guide aprovado "sala de controle refinada" + mockup
  Gen UI) + IBM Plex vendida (OFL) + `/assets` sem auth (`2ea9cd0`).
- **1** `/api/events` JSON + auth em 1 camada: token read-only (SÓ LAN,
  fail-closed 503/401, 403 de fora) OU sessão (fora da LAN exige
  Origin/Referer do painel — regra "Here Maps"); recusa = evento `auth`
  (`0208984`).
- **3** token auto-gerado no boot (valor em /srv/flux/secrets/eventos.token;
  arquivo ANTES do hash = auto-cura) + `flux token eventos [--gerar]`
  (`6f2cb66`).
- **2** broadcast no events.rs (INSERT+readback num lock) + SSE
  /api/events/follow (backlog `desde=`, ping 15 s, Lagged re-sincroniza do
  BANCO — buraco em stream é falha silenciosa) (`588fd80`).
- **4** /events novo: shell + Alpine vendido; append no topo com scroll
  compensado (detalhe NUNCA fecha), agrupa ×N, scroll infinito, busca ao
  vivo, hora local, medidor 5 min, pausar, Notification em background
  (`8835af2`).
- **5** dashboard: snapshot SSE push-só-quando-muda (teste matou o bug do
  campo `gerado` no hash), /api/saude (doctor) com dot no header, acordar
  com sessão, rescan-falha por flag genérica + evento (`86d6620`).
- **8** login: lockout global 3/90 s→5 min (LAN imune dos 2 lados),
  Turnstile (chaves do gate dev), manter conectado 30 d, sair de todos
  (`ebf2564`).
- **6a/6b** detalhe do projeto (API+SSE+logs ao vivo montando o handler da
  :7420) + AÇÕES com terminal ao vivo: migrate/fresh/seed/build/live/
  optimize/shield, matriz prod ⊆ dev (PROD NUNCA fresh/seed/build; shield
  é a exceção segura), uma por projeto, exec streaming linha a linha,
  live com STATUS REAL (hot+porta, `compose::live_status`) (`9544a35`,
  `26570db`).

Invariantes novos: painel.js NUNCA injeta HTML de dado do servidor (teste
garante); 1 SSE por página; contratos espelhados JS↔Rust referenciados
(linha_access, classe_status, dot); registro de ações é global entre testes
paralelos (nomes exclusivos). - **7** /observe em Chart.js 4.4.7 vendido: séries JSON (mesmas consultas
  do SVG), zoom 1h/6h/24h, picos marcados na curva, cores do style guide;
  observe_page.rs (1265 l.) DELETADO — observe.rs (dados) intacto
  (`4d97773`).
- **9a** SCHEMA v7 `events.host` + filtro host/ambiente (dev = `-d.`/
  `vite-*`; interno sai dos dois; ambiente inválido = nunca casa) + chips
  dev/prod e select de host no /events (`3dbefbc`).
- **9b** limiares do vigia na UI: GET/POST /api/vigia/limiares (derivados
  com a MESMA fórmula), card Vigia editável, vale ≤60 s (`4203764`).
- **docs** panel.md reescrito (arquitetura shell+API, auth 3 camadas,
  login endurecido, ações), cli.md (token eventos), STATUS + PROGRESSO
  (`b3c381c`).

FORNADA COMPLETA (13 fatias + docs). **DEPLOYADO 03/11 por ordem do
Gabriel**: git archive master → ~/flux-src na VM → build release (2 min,
frio) → backups `fluxd.bak-20261103-pre-painel` +
`flux.sqlite3.bak-20261103-pre-v7` → swap + restart → schema v7 aplicado
no arranque, eventos.token auto-gerado (0600). Regressão provada ao vivo:
login 200 com "manter conectado", /api/events 401 sem credencial / 200
com token na LAN (71.964 eventos), /events 303→login sem sessão, assets
vendidos 200, MCP :7430 no ar. **Pós-deploy no celular (4G): página vazia
— Rocket Loader do Cloudflare (ON na zona, marcador /cdn-cgi no HTML)
sequestrava os <script defer> e quebrava a ordem Alpine←painel.js; fix
`5215dbd`: data-cfasync="false" nas tags (opt-out documentado, por
script — não mexe na zona) + redeploy em LF (o primeiro archive saiu
CRLF pelo autocrlf). Restou: passeio do Gabriel no browser;
'/observe' pinado como "FICA ÚNICO" no plano — DELETADO por escopo
explícito (todas as páginas viram API+SSE); anotar no execution-plan se
ele ainda for referência.

## 31/10 — Doorman: `flux doorman <host>` imprime a request COMPLETA em tempo real, no terminal, sem gravar nada (`WIP → commit`)

- **Pedido do Gabriel**: o access do painel só mostra metadado (`events.rs:94` — o corpo NUNCA é lido pelo fluxd, o gate repassa em stream); ele queria ver tudo que vai pro zcode-api. Modelo escolhido: TAP NO CAMINHO, não log em disco.
- **Mecanismo**: ouve em `127.0.0.1` (`--ouvir`, 7440), imprime cada request (headers com authorization/x-api-key/cookie redigidos + corpo inteiro, JSON bonito quando parseia) e repassa com o HOST PÚBLICO preservado na autoridade da URI (diferente do proxy do fluxd, que aponta pro container) — Caddy roteia, gate do dev e gate Bearer seguem intactos. Flags: `--respostas` (SSE flui VIVO pedaço a pedaço), `--so-respostas`, `--cru`, `--n N`, `--janela 30s|10m|1h`. Ctrl+C encerra; nada em disco na VM nem no PC. O cliente aponta pra ele (`ANTHROPIC_BASE_URL=http://127.0.0.1:7440 opencode`).
- **Estrutura**: `comandos/doorman/{mod,registro}.rs` — formatação PURA separada (padrão panel/), 10 testes novos. Deps novas JUSTIFICADAS: `http-body` (corpo tee via `poll_recv` do canal, sem tokio-stream) e `chrono` (hora local; std não tem, painel resolve via SQLite). Workspace ganhou `hyper/server` (axum unificava pros outros; dev-dep não unifica no binário — descoberto no build).
- **PROVADO em runtime**: upstream dummy (POST JSON ecoado + SSE de 3 pedaços — request pretty, resposta bufferizada, SSE ao vivo) E zcode-api REAL via Caddy (`/health` 200 com Bearer — Host público atravessando o gate). `--n` para o accept com graça de 10 s nos fluxos abertos.
- **Limitações declaradas (v1)**: HTTP puro só (HTTPS pede MITM TLS); corpo de request bufferizado inteiro; sem ws/upgrade; sem pool de upstream. Corpos NÃO são redigidos de propósito (é a razão de ser do comando) — headers sensíveis sim.
- TRIO verde no WORKSPACE inteiro (463 testes) — fecha o WIP que a sessão do `/events` contornou com escopo `-p fluxd`.

## 31/10 — `/events`: detalhe expandido fechava sozinho — auto-refresh comia o `<details>` aberto (`377fada`)

- **Causa**: o swap do `innerHTML` do `<tbody>` a cada 5 s (26/10) recriava todas as
  linhas — qualquer `<details class="cru">` aberto morria em ≤ 5 s. Sintoma relatado
  pelo Gabriel: "expando um evento e ele fica fechando sozinho".
- **Correção** (JS-only, mesma autorização de JS mínimo de 26/10): ciclo com
  `details[open]` no corpo da tabela pula fetch E troca, com rótulo visível
  ("pausado com detalhe aberto — fecha para retomar"); a checagem roda também na
  chegada da resposta (clicou durante fetch em voo = troca não acontece). A leitura
  congela em vez de reabrir com linhas deslizando; retoma no ciclo seguinte ao fechar.
- **TRIO verde com escopo `-p fluxd`**: o workspace INTEIRO está vermelho no fmt pelo
  WIP `doorman/` de outra sessão (não formatar trabalho alheio). Testes do painel
  continuam verdes.
- **NÃO deployado**: fluxd na VM exige rebuild + `mv` (reinicia o daemon) e outra
  sessão está monitorando eventos — deploy aguarda janela livre, ok do Gabriel.
  Anotação: STATUS 26/10 dizia a reforma do /events "NOT deployed", mas o sintoma
  novo já está ao vivo — houve deploy posterior sem anotação no STATUS.

## 28/10 — `/.worktrees/` fora da sync: GLOBAL_IGNORES + toml do vippers + réplica órfã isolada na VM (`890d2e0`)

Contexto: o worktree de agente de hoje (`vipers/.worktrees/fix-here-loading`,
cópia COMPLETA do repo com `.git` aninhado, 136 MB no Windows) cruzou pra VM
pela sync — 140 MB em `/srv/flux/projects/vippers/.worktrees`. Pedido do
Gabriel: por enquanto, worktree de agente não entra na VM (sem desenho de
slots/Orca ainda).

- **Código** (`890d2e0`): `/.worktrees/` no `GLOBAL_IGNORES` (`sync/spec.rs`),
  ancorado na raiz (padrão dos dirs gerados — evita casar qualquer nível) e
  doc comment marcando TEMPORÁRIO/revertível. Teste de caracterização
  `ignores_globais_sao_verbatim_da_spec_02` atualizado junto. TRIO verde.
- **Sessão viva**: ignore mutagen só vale em sessão recriada — `extra_ignore`
  no `flux.toml` do vippers já vale no CLI instalado (velho), sem depender de
  flux.exe novo; quando o binário atualizar, o `ignores()` deduplica e o
  extra vira no-op. `flux sync reset` recriou `flux-vippers` e convergiu sem
  pendências (ignore confirmado no `mutagen sync list -l`).
- **Réplica órfã**: ignore novo não apaga o que já foi — `mv` de
  `/srv/flux/projects/vippers/.worktrees` pra `/tmp/vippers-worktrees-orfa-2810`
  (reversível, nada apagado); 20 s depois não voltou, sessão ok. Fonte no
  Windows intacta.
- **Pendência herdada**: o ignore global vale pra sessões novas de QUALQUER
  projeto só quando o flux.exe instalado atualizar (continua velho).

## 27/10 — Doctor (fábrica inteira em 10 s), tool MCP `flux_doctor`, gatilho "doctor primeiro" na skill e PHPUnit FORA da VM com o banco da VM (`7c19ba8`, `00932e0`, `82c9926`, `565356f`)

Contexto: Gabriel pediu três coisas — um `flux doctor` que valida a fábrica
toda (hoje cada "por que não está funcionando" custa ~20 min de investigação),
a tool MCP com um gatilho que mande o agente rodar o doctor ANTES de quebrar a
cabeça (decidiu: regra na skill `flux`, sem hook), e rodar PHPUnit FORA da VM
usando o banco da VM. Investigação com 3 agents de exploração antes de
propor; plano aprovado no modo de planejamento. Entregue em 4 commits de
código, TRIO verde em cada (468 testes no fim):

- **Doctor** (`7c19ba8` + `565356f`): fonte única `fluxd/src/doctor.rs` —
  vereditos read-only por projeto (containers pela agregação do `flux ps`,
  sync pela visão fluxd, own-db read-only com coerência app×banco, assets
  Laravel, hosts estruturados, sono informativo) — NUNCA acorda container.
  `GET /doctor` atrás do gate, CLI `flux doctor [projeto]` (primeiro helper
  de cor ANSI do CLI, com detecção de TTY) que acrescenta o que só o Windows
  sabe: sessões mutagen LOCAIS e getaddrinfo dos hosts. Exit 1 com vermelho.
  Ajustes que o primeiro smoke real exigiu (declarados no `565356f`): relato
  de sync >1 h vira `relato-velho` com idade humanizada (o "71 problemas" do
  vippers era relato de 21/10 — watch parado, não sintoma atual); DNS pro
  Cloudflare é verde pelo túnel (hosts file só tem `zcode-api-d`); modo
  focado sem o "agregado ilegível".
- **MCP** (`00932e0`): tool `flux_doctor` no catálogo + dispatch + instructions
  ("rode primeiro quando algo não funciona"); chama o MESMO handler do
  `GET /doctor`; fantasma vira `isError` com a causa. Provada por HTTP na VM.
- **Gatilho na skill** (fora do repo): SKILL.md do plugin `flux` ganhou o
  item 0 do "Debug rápido" (sintoma = doctor antes de investigar) + a tool na
  tabela MCP + changelog. Sem hook — decisão do Gabriel ("só regra na skill").
- **PHPUnit fora da VM** (`82c9926`): chave `[db] expose = true` publica
  `192.168.140.2:3306` (host-only, LAN-only — mesma confiança do adminer
  :8081). Porta EXCLUSIVA: colisão com outro flux-db = erro ANTES do up com o
  dono na causa (nunca o bind falho silencioso do 5173). Fast path do
  `garantir` compara o YAML gerado com o gravado — divergência recria o
  container, o volume preserva o dado. MUDANÇA DE COMPORTAMENTO DECLARADA:
  relaxa opt-in a regra a68e4ba (nenhuma porta no banco) — agora há
  consumidor de verdade. IP host-only virou fonte única
  (`flux_common::nomes::VM_IP`; eram 2 cópias: sync do CLI e bind do MCP).
  Fato que destravou: PHP 8.5.12 + PHPUnit 12.5.30 + vendor/ JÁ funcionavam
  no Windows e o usuário do banco já era `vippers@'%'` — faltava SÓ o
  caminho TCP.
- **Deploy + prova real**: fluxd reconstruído na VM (repo re-extraído de
  `git archive` do HEAD, build release 1m45s, backups
  `fluxd.bak-20261027-doctor{,2}`). vippers com expose → `docker port`
  prova `3306/tcp -> 192.168.140.2:3306`; `vippers_test` criado com GRANT;
  `.env.testing` no Windows (derivado do `.env` — Laravel NÃO faz merge entre
  eles, o primeiro `.env.testing` mínimo quebrou no `HERE_API_KEY`; protegido
  por `.env.*` no .gitignore). **PHPUnit 9 tests · 58 assertions OK no
  Windows contra o banco da VM (1m41s), `vippers_dev` intacto (200 tabelas
  nos dois lados).** Doctor ponta a ponta: 5 projetos varridos, vippers
  ACORDADO/banco healthy/buildado, dois relatos-velhos nomeados (5d21h,
  8d4h), 2 sessões locais com conflito/problemas flagradas.

Pendências deixadas no caminho: `flux watch` está PARADO no Windows desde
21/10 (os relatos-velhos que o doctor expõe — rodar o watch); sessão
`flux-vipa` com 1 conflito e `flux-presente-digital` com 2 problemas de
scan/transition (o doctor flagra, correção é manual); 3 projetos sem
`flux build` (base-laravel, memap-api, vamofecha — doctor aponta); o CLI
instalado do Gabriel (`flux.exe` no PATH) ficou NA VERSÃO VELHA por decisão
de não relincar binário em uso — o novo está em
`Projetos/Flux/target/release/flux.exe` (substituir quando ele quiser);
flux.toml do vippers editado (expose) SEM commit — repositório dele tem
trabalho paralelo não-commitado de outra sessão.

### 27/10 (tarde) — watch autostartado com regeneração, sessões órfãs limpas

Pedido do Gabriel: arrumar as sessões fantasmas, fazer o watch autostartar E
se regenerar, sem afetar o XYZCode; autorizou atualizar o flux. Feito:

- **Sessões órfãs terminadas**: `flux-vipa` (alpha `vippers-afiliados-dev`
  — pasta DELETADA, órfã dupla) e `flux-presente-digital` (pasta existe,
  projeto desregistrado do fluxd). `mutagen sync terminate` — one-way
  replica, repo Windows intocado; `flux up` na pasta recria se quiser.
  Restaram 6 sessões, todas com projeto registrado — fim do 404 a cada tick.
- **Autostart + regeneração** (padrão caseiro do Startup dele, zero
  dependência nova, zero efeito no XYZCode): `tools\flux-watch.cmd` (loop
  infinito: roda o watch, se cair espera 10 s e religa; log em
  `%LOCALAPPDATA%\flux-watch.log` com teto de 5 MB) + `flux-watch.vbs` no
  Startup (janela oculta, mesmo padrão dos vbs do caddy/coredns). O binário
  do serviço é a CÓPIA em `~\.flux\bin\flux.exe` — descoberta do dia: o
  `flux` do PATH dele é um shim (`bin\flux.cmd`) apontando DIRETO pro
  `target\release` — o build de ontem já atualizou o "instalado" de graça,
  mas watch rodando do target TRAVARIA builds futuros (cargo não substitui
  .exe em execução); a cópia isola o serviço do build.
- **Provas**: regeneração 2× (kill -9 → religa com 10,04 s medidos — o 1º
  teste expôs que `timeout /t` ABORTA sem console interativo e viraria
  spin; trocado por `ping -n 11`); watch medido: 8,2 MB residente, 0,1%
  CPU + ~40 ms/tick do mutagen filho; `flux doctor vippers` 100% VERDE com
  sync `sincronizando` (relato fresco) e log sem 404.
- **Remendo no diagnóstico anterior**: o CLI do Gabriel nunca esteve
  "velho por escolha" — o shim aponta pro target; a pendência acima morreu
  junto (o PATH já serve a versão nova).

## 26/10 — Vigia configurável por projeto (base 24/min), falso positivo do painel morto, `/events` reformado com filtros e auto-refresh JS (`34769ac`, `23e17cd`, `1ffa7fc`)

Contexto: Gabriel abriu o vippers e viu "Too Many Requests" — diagnóstico do
dia provou que o 429 NÃO veio da VM (zero 429 nos eventos, zero request de
`vippers-d` chegando, edge limpa em rajada de teste pelo mesmo IP público);
foi na borda CF/WARP (tag do WARP de volta nos headers dele — mesma história
do incidente de 24/10, agora bloqueando em vez de fazer loop). Efeito
colateral do diagnóstico: o vigia disparou `recarga 10x/min` às 18:02 contra
o PRÓPRIO painel dele aberto (meta-refresh de 5s = 12/min > limiar 8) —
falso positivo permanente por design.

Pedido dele em cima disso: suportar atualização de até 23x/min sem alerta,
comando por projeto para o limite base, os outros limiares derivados do base,
aplicar na hora sem reiniciar, e reformar a exibição dos logs do painel com
JS liberado ("pode ter js sim"). Entregue em 3 commits, TRIO verde em cada
(290 testes no fluxd):

- **Vigia** (`34769ac`): default do limiar de recarga 8 → **24 recargas/min**
  (comportamento DECLARADO: loop real de 15–24/min deixa de disparar a régua
  de recarga; o caso WARP segue coberto pela dança de ws e pela borda de
  120/min). Martelada e ws DERIVAM do base com PISO nos valores calibrados
  dos incidentes (`max(180, base×7)` e `max(6, base÷4)`) — base pequeno herda
  exatamente a régua de 24/10, derivar nunca afrouxa abaixo do piso. Régua
  de recarga agrupa por **IP + HOST + caminho** (a `/` do painel e a `/` de
  um projeto não são a mesma página — bug de precisão aproveitado e fechado).
  Override por projeto em `settings` (`vigia_base|{projeto}`), lido A CADA
  ciclo: vale em ≤60 s sem reiniciar o fluxd.
- **API + CLI** (`23e17cd`): `GET /vigia` (default + overrides com limiares
  derivados) e `POST /vigia {projeto, base|null}` (grava/remove com 404/422
  com causa e RODA o ciclo do vigia NA HORA — o operador não espera o
  sampler). `flux vigia status|set <projeto> <limite>|reset <projeto>`,
  comando global como o gate; set/remove viram evento (auditável).
- **Painel /events** (`1ffa7fc`): filtros por escopo (chips dos escopos
  existentes), nível e busca na mensagem — tudo server-side com bindings e
  página clamped ao total filtrado; access renderiza estruturado (método+
  caminho, badge de status com cor por faixa — 429/5xx em vermelho —, duração
  e host) com a mensagem CRU integral num `<details>`; linhas warn/error
  destacadas; JS mínimo AUTORIZADO: a página refetcha a si mesma a cada 5 s e
  troca só o corpo da tabela — pausável, aba oculta não refetch, falha de rede
  visível no rótulo. `formato.rs` ganhou `parse_access`/`classe_status`/
  `query_encode`/`query_decode` (busca com acento sobrevive à query string).

Docs: `docs/cli.md` (Security tools + changelog), `docs/panel.md` (/events +
contrato de JS), `docs/STATUS.md`. **PENDENTE: deploy do fluxd na VM** (o
binário do dia a dia continua o de 24/10 — rebuild via `flux vm ssh` segue o
procedimento de sempre, mv não cp). Gap notado sem mexer: `flux gate`
(24/10) nunca entrou na tabela Security tools do `docs/cli.md`.

## 24/10 (parte 4) — VIGIA de anomalia no sampler: recarga em loop, martelada por IP e dança de ws disparam evento (`ea77d91`)

Pedido do Gabriel depois do incidente fechado: "como melhorar o log pra
coisas bizarras nunca mais passarem sem serem notadas". O vigia roda no
ciclo do sampler (60 s), varre a janela recente de `events` e dispara
UM evento `warn` escopo `anomalia` por sinal, com anti-spam de 15 min por
métrica+IP (`vigia_alerta`): **recarga em loop** (mesmo IP + mesmo documento
GET 200 > 8×/min), **martelada** (> 180 requests/3 min por IP) e **dança do
websocket** (> 6 upgrades `/@vite/ws`/min por IP). Limiares nascidos das
medições dos dois incidentes. **NUNCA bloqueia** — o pânico segue manual
(o "atacante" do incidente era o próprio operador). Vigia olha TODO MUNDO,
inclusive IP confiável (decisão do Gabriel: "os piores problemas vieram do
dev"). Infra: schema v6 (`events.ip` — o IP real virou coluna agregável;
`vigia_alerta`); `Origem` carrega o ip; painel ganhou card Vigia com
prova de vida do detector (`vigia_ultimo_ciclo` — silêncio sem marca de
ciclo = vigia morto). Deploy `fluxd.bak-20261024-vigia`, primeiro ciclo
registrado. TRIO verde (285 unit + 9 integration).

## 24/10 (parte 3) — Incidente "auto-ddos" FECHADO: WARP matava o ws do HMR (`89ffac4` + relatório em [docs/incidentes](docs/incidentes/2026-10-24-auto-ddos-warp-vite.md))

Causa raiz do loop de reload que o Gabriel viu (e da rajada de 22/10): **o
Cloudflare WARP do Windows fechava o websocket do HMR em ~1–2s**; o client do
Vite, ao perder a conexão, testava o servidor e disparava `location.reload()`
em loop — 2 abas × ~3s = o "auto-ddos por causa do vite". Prova por exclusão
com medida em cada elo: o servidor Vite nunca manda `full-reload` (escuta do
ws cru: só `connected` + silêncio), nenhum arquivo mudava, sync limpa, zero
4xx/desafios no HAR, e o ws aguenta 40s+ em TODOS os elos quando a origem não
é o browser com WARP. Relatório completo com a cadeia de evidências em
`docs/incidentes/2026-10-24-auto-ddos-warp-vite.md`.

Ações: varredura completa da zona CF com a API (autorização do Gabriel) —
`cache_level` aggressive→**basic** (aggressive ignorava query string: módulos
do Vite e `livewire.js?id=` podiam vir velhos), **regra de cache BYPASS** para
`-d.bitello.xyz` + `/livewire/*` + `/__flux/*`, `min_tls` 1.0→**1.2**,
`security_level` medium→**essentially_off**; proteções LIGADAS: browser
integrity, WAF custom bloqueando `/wp-*`//phpmyadmin//.env//.git//xmlrpc na
borda (scanner não acorda mais a VM) e rate limit de login 10 POSTs/10s por IP
(Bot fight/Precursor seguem OFF de propósito — sem isenção de IP no Free).
E no vippers: fix do RangeBoundsInput (commit `1ba826a0` no cms3). O widget
`DriverAvailability` polla `10s` por design (só com corrida em andamento) —
decisão de manter/afrouxar é do Gabriel.

**Pendente de segurança**: rotacionar token CF + chaves R2 (passaram por chat);
`flux gate senha`; Turnstile; poda `events`; `APP_KEY` dev.

## 24/10 (parte 2) — Gate do dev com DESAFIO DE SENHA: IP novo pede senha, 5 erros banem, acerto confia 30 dias; Turnstile no form (`225099f`)

Evolução pedida pelo Gabriel no mesmo dia ("confiar no ip… pede uma senha…
se errar 5x bloqueia… 30 dias… página html pura que manda pro rust…
todas as proteções… captcha do cloudflare"): o gate LAN-only deixa de
recusar todo externo e passa a ter UM desafio controlado (`gate.rs` novo,
fail-closed em tudo — é mecanismo de segurança):

- IP externo novo em host `-d` → página HTML PURA de senha servida pelo
  fluxd (401, CSP sem inline com só o widget da CF, no-store, DENY frame,
  noindex, zero eco de entrada, redirect pós-login validado contra open
  redirect). SEM acordar container.
- Senha certa = `gate_trust` 30 dias + contador zerado; 5 falhas (senha OU
  captcha) = `gate_ban` eterno até `flux gate unban <ip>` (CLI global, túnel
  :7420, atrás do token). Acerto → 303 de volta ao caminho original.
- Argon2id na settings; gerada pelo fluxd = 256 bits, mostrada UMA vez.
  Hash ausente/corrompido = sempre inválido (fail-closed). Sem senha
  definida o desafio nunca passa.
- Turnstile do Cloudflare: siteverify server-side obrigatório quando
  configurado (remotoip, timeout 10s, rede/timeout = recusa). A chamada
  HTTPS vai pela PONTE TLS do Caddy (`127.0.0.1:2016` →
  challenges.cloudflare.com, adicionada ao Caddyfile da VM — `admin off`
  exige RESTART, não reload) — zero stack TLS nova no Rust.
- Toda tentativa vira access com dump de headers + evento escopo `gate`.
- API de controle: `GET /gate`, `POST /gate/senha|unban|revogar|turnstile`.
  CLI global: `flux gate status|senha|unban|revogar|turnstile`.
- SCHEMA_V5 (`gate_trust`/`gate_ban`/`gate_tentativa`); `rand_core` promovido
  a dependência principal (OsRng do salt em runtime).

Provas ao vivo (deploy backup `fluxd.bak-20261024-gatedesafio`): LAN 200
direto sem senha; externo novo 401 desafio; 5 chutes = 401×4 + 403 ban;
banido recebendo senha certa = 403 (ban vence); unban por CLI; senha certa
= 303 + IP confiável = 302 do app Filament; edge CF real = 401 desafio;
ponte do siteverify provada (CF responde na ponta). TRIO verde (273 unit +
9 integration).

**Pendente do Gabriel**: criar o widget do Turnstile no dashboard CF e rodar
`flux gate turnstile <site> <secret>` (sem isso o form roda SEM captcha, com
warn); trocar a senha de teste com `flux gate senha` (gera forte e mostra 1×).

## 24/10 — Access 100% auditável (xff/ua/dump de headers) + gate LAN-only de dev (`21e322f`)

Pós-forense php2shell (ver seção 22/10): o caso fechou com "nada executado,
mas o gatilho por HEADER seria invisível no log". O Gabriel pediu duas coisas:
**tudo 100% auditável** e **`-d` só abrir pra LAN**. Entregue num commit só
(`crates/fluxd/src/{events,router,waf,beat}.rs` + `tests/integration.rs`):

- `events::access` grava `xff=` + `ua="…"` em TODO request. Request EXTERNO
  (mesma régua do WAF — `waf::fonte_externa`: `cf-connecting-ip` > XFF >
  `ConnectInfo`) carrega `hdrs[nome=valor; …]` com o dump completo de headers,
  teto de 2 KiB, `cookie`/`authorization` REDIGIDOS (`<redigido:NB>` — segredo
  de sessão não vira linha de log). Path do log passou a incluir a query.
- Bloqueio do WAF virou evento `warn` escopo `waf` com o mesmo dump — antes
  só ia pro journal, e bloqueio de WAF é exatamente o tráfego que interessa
  auditar. O `WafLayer` agora carrega `Arc<AppState>` SÓ para isso.
- Gate LAN-only: host de dev (`-d`/`vite-*`/custom-dev) responde só pra
  allowlist LAN (192.168.140.0/24 + loopback). Externo = 404 brandiado ANTES
  de qualquer wake/proxy/hold (request de fora NÃO acorda container) e vira
  access auditado. Beat de dev idem (rota real não passa pelo fallback do
  router — o corte mora dentro do handler). Exceção ÚNICA: `zcode-api`
  (plano de controle, mesma do redroom).
- **Comportamento declarado**: hosts de dev deixaram de responder via túnel
  Cloudflare. Acesso do Gabriel = hosts file no Windows → Caddy :443 da VM
  (CA interna já confiável). Sem isso, o próprio browser dele leva 404.

Provas ao vivo (deploy backup `fluxd.bak-20261024-gate`): loopback LAN 200,
loopback externo 404, `zcode-api-d` externo 400 do app (passou pelo gate),
edge CF real em `vippers-d` → **404** com o evento gravando
`cf-connecting-ip=<meu IP público>` + `cdn-loop=cloudflare` + UA completo —
o request "sem rastro" agora deixa rastro inteiro. Painel 200, MCP :7430 de pé.
TRIO verde (258 unit + 9 integration). Pendente da conversa: poda de `events`
(A1 da rajada) e rotação do `APP_KEY` de dev — oferecidos, sem ok ainda.

## 22/10 (noite, parte 2) — MCP vai pra DENTRO da VM (`:7430/mcp`) + sync do vippers consertada (`1d02df8`, `8cd096d`)

**Correção de rota do Gabriel**: "o MCP era pra usar URL vindo de dentro do
servidor, sem processo do flux no Windows". O stdio do CLI ficou (é o
caminho do túnel SSH, útil sem LAN), mas o transporte CANÔNICO agora é o
fluxd servindo `http://192.168.140.2:7430/mcp` — LAN-only no host-only da
VirtualBox (nunca 0.0.0.0 nem Cloudflare), MESMO gate de token da API de
controle (fail-closed; recusa vira evento). Dispatch chama os HANDLERS da
API direto (a mesma fonte do que o CLI vê via HTTP). Envelope + catálogo +
whitelist do flux_tool + agrupamento do flux_ps movidos pra
`flux-common::mcp` (trait `Despachante`) — os dois transportes não podem
divergir. Prova viva do host: initialize (eco da versão), `flux_status
vippers` com dado real, 401 sem token. Backup `/tmp/fluxd.bak-20261022-mcp-http`.

**Sync do vippers (84 transition problems persistentes)**: full rescan não
convergia. Causa raiz: `bootstrap/cache/filament/panels` (dono root do
container, herança do incidente 20/10) e `public/storage/site/**` (uploads
do disco público que só existem na VM — o one-way tentava APAGAR do beta o
que o alpha não tem; a permission denied estava, por acidente, PROTEGENDO
mídia real). Fix: os dois caminhos entraram no GLOBAL_IGNORES (estado de
runtime da VM, mesma família de `/storage/`) + reset. Resultado: `ok · sem
pendências`. NUNCA "consertar" com chown+delete — é perda de dado.

Plugin 0.1.1: sem MCP embutido; o MCP `flux` (http) registrado na config do
USUÁRIO (backup `config.json.bak-flux-mcp`) — segredo não vai em arquivo
versionado.

## 22/10 (noite) — MCP do flux (`flux mcp`) + endpoint db/query read-only + plugin zcode (`e9adb56`…`482cbba`)

**Pedido do Gabriel**: IA não pode ficar rodando comando no terminal — o flux
vira MCP. E: apagar a skill avulsa do flux, criar plugin zcode com comando de
init, aviso no AGENTS.md, skill nova e hook que barra `docker` no host.

**`flux mcp`** (`crates/flux-cli/src/comandos/mcp/`, 5 arquivos): MCP sobre
stdio (JSON-RPC 2.0, uma mensagem por linha) SEM SDK — envelope, handshake
(echo da protocolVersion do cliente), `tools/list`, `tools/call`. 9 tools:
projetos, status, ps, sync_status (sessão mutagen local + visão do fluxd com
veredito honesto ok/atenção), db_status, logs, acordar (lease+up+poll),
db_query (SQL read-only), tool (WHITELIST npm/npx/composer/php artisan —
testada). Falha de tool = resultado `isError` com a causa classificada da
API; stdout é SÓ protocolo (diagnóstico no stderr); contexto com regra única
em `contexto_de_dir` (variante sem `exit` — processo long-lived não morre).

**db/query no fluxd** (`POST /projects/{name}/db/query`): guarda de escrita
com UM dono (`banco::sql_e_leitura` — statement único, SELECT/SHOW/DESCRIBE/
EXPLAIN, sem `FOR UPDATE`/`LOCK IN SHARE MODE`), senha de root do STATE pelo
`sql_exec` existente (virou `pub(crate)`), teto 1 MiB, USE de contexto com
`identificador_seguro`. Projeto sem `[db] own` = 422.

**Deploy**: base da VM conferida por md5 ANTES do overlay (4 arquivos), build
na VM (38,9 s), backup `/tmp/fluxd.bak-20261022-mcp`, swap, restart, smoke
vivo: `SHOW TABLES` no `vippers_dev` pela TOOL MCP no release exe (12+
tabelas na saída), `DROP DATABASE` recusado 422 com a causa.

**Plugin `plugins/flux/`** (0.1.0 + `plugins/marketplace.json`): skill
(regras de ouro + mapa das tools MCP + changelog), `/flux:init` (reconhece
terreno → escreve flux.toml com chaves conhecidas → valida parse com
`flux status` → garante bloco Flux no `.zcode/AGENTS.md` do projeto → nunca
sobe `up` sozinho), hook PreToolUse `docker-guard.js` (recusa comando que
começa com docker, case-insensitive, com a explicação — host nem tem
Docker; ssh→docker passa porque o guard é de prefixo), `.mcp.json` apontando
`target\release\flux.exe mcp` (caminho absoluto — o plugin é desta máquina).
Skill avulsa `~/.zcode/skills/flux` aposentada em `skills-disabled/`.

TRIO verde (fmt + clippy -D warnings + 401 testes, +23 novos). Armadilha de
hoje: crases na mensagem de commit = command substitution no Git Bash
(mensagem do commit `flux mcp` nasceu com buracos — amend imediato, commit
local meu, sem push).

## 22/10 (madrugada) — own-db v2: o compose do projeto fica SEM banco; o flux baixa sozinho (`4cece4a`…`b291f62`)

**Pedido do Gabriel depois de ler a v1**: "que merda é essa, ele já tem
mysql, por que tem aqui de novo — não é para ter no compose, ele baixa
sozinho se eu coloco a config que aponta pro mysql em vez do mariadb". O
service `mysql` que a v1 tinha colocado na base do compose do vippers era
declaração duplicada — saiu.

**Contrato v2**: compose do projeto SEM service de banco; `[db] own = true`
+ `[db] image = "mysql:9.3"` (opcional, default `mysql:8.4`). Quando o
render não tem service, o fluxd gera a definição sozinho com credenciais
GERADAS uma vez por grupo no settings do state (`randomblob` 24 → 48 chars
hex; user/senha/root não compartilham entre grupos) e **sincroniza o
usuário MySQL a cada up** (`CREATE USER IF NOT EXISTS` + `ALTER USER`) —
cobre container que já existia com credenciais antigas. A injeção `DB_*`
no app continua vencendo o `.env`, então as credenciais geradas são
invisíveis pro projeto. Se o compose TIVER o service, a captura dele vence
(v1 segue válida para quem declara).

**Dois aprendizados do cutover v2, ambos apanhados no runtime**:

1. Container recriado com env nova **pula o init** (datadir existe) — a
   senha REAL do datadir ficou a antiga enquanto a env dizia a nova →
   `Access denied for 'root'`. Fix `b291f62`: a senha do SQL vem do STATE
   (`-e MYSQL_ROOT_PASSWORD` no exec), nunca da env do container; para o
   vippers as credenciais do datadir foram semeadas no settings
   (`root_password`/`vippers`/`password` — as mesmas que o compose dele
   sempre usou) — zero perda de dados, zero re-seed.
2. O fast path de container saudável agora também sincroniza
   usuário/database — convergência sem recriar nada.

Prova final: up completo com `services: php` no compose (mysql fora),
evento "flux-db-vippers gerado pelo flux (imagem mysql:9.3, sem service no
compose)", `vippers_dev` intocada (482 migrations, rides do fixture no
lugar), `/cms/login` 200, live religado. O compose do vippers ficou
php-only (o outro agente do Gabriel tinha chegado lá junto — `c7500d1d` —
e também consertou o VehicleSeeder por id em `994689ca`).

## 21/10/2026 (noite) — feature: banco PRÓPRIO do projeto (`[db] own`) — o vippers sai do MariaDB global para o MySQL do próprio compose; 6 SIM provados em runtime

**O pedido do Gabriel** (depois do episódio das seeders locais): "cansei,
crie compat total — vippers tem mysql que dorme junto com o vippers e acorda
junto com ele; todos dev ou worktree usam o mesmo mysql com databases
diferentes, que se ficarem inativos 1 semana apagam; tire as gambiarras do
`.flux`; pode apagar do MariaDB as dbs do vippers". Modelo do flux-db, versão
vippers: **1 MySQL centralizado por grupo**, todas as instâncias se
alimentam dele.

**O mecanismo** (novo `crates/fluxd/src/banco.rs`, 6 commits `1fce1c3`…
`85e927a`):

- `[db] own = true` (+ `grupo`, default = nome do projeto; `ttl_days`, default
  7). O compose do projeto declara o mysql; o fluxd captura o service do
  RENDER DO ENGINE (imagem + env verbatim — credenciais são as do compose,
  `.env` da VM não muda) e materializa **UM container único**
  `flux-db-{grupo}` na `flux-net`, volume nomeado por grupo, compose gerado
  em `/srv/flux/state/db/{grupo}/compose.yml`, healthcheck como gate do up,
  NENHUMA porta publicada (regra `a68e4ba`).
- Instâncias (dev + worktrees registrados como projetos com `grupo =
  "vippers"`) recebem o pacote `DB_*` COMPLETO injetado no override
  (`DB_CONNECTION=mysql`, `DB_HOST=flux-db-{grupo}`, `DB_DATABASE=
  {nome}_{env}`, user/senha do compose) — vence `.env`, mesmo mecanismo de
  sempre; phpmyadmin do compose ganha `PMA_HOST` pro mesmo alvo.
- Dorme/acorda junto: `up` garante container saudável + database ANTES do
  `compose up` do app; wake acorda o banco ANTES dos containers; sleep
  (stop)/down → `dormir_se_ninguem` — o banco para só quando a ÚLTIMA
  instância do grupo para (falha de listagem NUNCA põe o banco pra dormir).
- TTL: database de dev sem interação além de `ttl_days` → mysqldump
  (`--single-transaction`, teto 64 MiB) em `/srv/flux/state/db-backups/` e
  DROP no sweep de 60 s. Prod nunca expira; database fora do padrão
  `{nome}_{env}` nunca é tocado. Teardown de dev temporário derruba o
  database dele na hora (com dump).
- `flux db status` deixou de ser stub (`GET /projects/{name}/db`): container,
  health, grupo, TTL e contagem regressiva por database.

**Provas em runtime** (todas no dia):

- Cutover do vippers: `migrate:fresh` **482 migrations no MySQL 9.3** — as 3
  view migrations gateadas (LEFT JOIN LATERAL) finalmente RODARAM (MariaDB
  não parseava); seed base 36 seeders; `CmsLocalSeeder` completo (12 rides,
  9 motoristas, 3 Voyagers, 5 ocorrências, 28 timelines, 8
  `professional_lives`); `/cms/login` 200.
- Dorme/acorda: `flux down` → banco `Exited` junto; request do browser →
  banco `Up (healthy)` + app de pé; **wake quente medido: start → healthy em
  5 s**; primeiro request pós-wake já entregou HTTP 200 (TTFB 1,3 s) via
  `api_hold`.
- TTL com prova real: projeto fake `vippers-zzz` (own, grupo vippers) com
  created_at 8 dias atrás → sweep fez dump (2 KB) + DROP + eventos warn;
  `vippers_dev` intocada (6d23h na contagem).
- MariaDB global: db `vippers` dumptada (2,9 MB) e DROPADA — `vipa` e demais
  intocados; dumps em `/srv/flux/state/db-backups/`.

**Gambiarras removidas do vippers**: `.flux/overlays/` de SpatialDialect e
das 3 migrations (fora o `live.bak`); `extra_ignore` voltou a guardar só o
`vite.config.js` do HMR; as 3 migrations voltaram ao upstream (`git
checkout`). O `config/vite.php` segue (mecanismo de live, não gambiarra).

**Dois bugs latentes apanhados ao vivo pelo recurso novo**: `temporary_clock`
errava `Invalid column type Null` com linha de sono sem sinal nenhum
(fazia TTL e expire de temporários pularem o projeto PARA SEMPRE — fix
`1ff9b3d`) e o dump do TTL usava backticks em string de SHELL (command
substitution — fix `85e927a`). Lição de deploy: `tar` preserva mtime do host
e o cargo da VM considerou tudo fresco — build no-op disfarçado de "Finished
in 27 s"; o `mv` para `/usr/local/bin` também ficou de fora de uma rodada.
Backups do binário: `fluxd.bak-20261021-pre-owndb{,2}`.

**Pendências conhecidas**: `flux db dump/restore/console` seguem stub;
painel ainda não mostra o bloco de banco próprio (eventos aparecem no log);
worktree como projeto registrado continua convenção manual (`grupo` aponta
pro principal). VehicleSeeder do vippers segue não-idempotente (1062 em
re-seed; contorno = zerar `vehicles`/`vehicle_statuses` antes).

## 21/10/2026 (noite, antes) — bug: colisão da 5173 deixou o vippers "não subiu" — fix na raiz (override NUNCA publica porta de host, `a68e4ba`)

**O sintoma**: `https://vippers-d.bitello.xyz` servia a página "vippers não
subiu após o timeout de health". O health nunca rodou: o container
`flux-vippers-dev-php-1` estava `Running`+`healthy` (healthcheck interno no
`localhost:2019`) porém **sem rede nenhuma** — `NetworkSettings.Networks={} `
e `Ports={}`. O router (`decision.rs:259`) via "acordado sem proxy_target"
e devolvia a página de falho; 297 WARNs no journal.

**A cadeia, toda provada no journal do dockerd**:

1. Os overrides do vippers E do presente-digital publicavam
   `ports: "5173:5173"` no host (o parâmetro `publicar_vite` do
   `override_yaml` — desenho antigo do modo cross-origin, superado pelo
   same-origin, mas o código tinha ficado).
2. 18:55 — presente-digital subiu com live e segurou o 5173 do host.
3. 19:01:53 e 19:01:55 — wake do vippers: `docker start` falhou 2× com
   `Bind for 0.0.0.0:5173 failed: port is already allocated`.
4. Start que falha na programação de portas deixa o container com os
   endpoints consumidos — a partida seguinte (19:02 e depois 19:17:15)
   sobe SEM tentar anexo de rede (zero `sbJoin` no journal; classe de bug
   conhecida do moby). O fluxd ainda logou "live server iniciado" com o
   start falhando — mentira do wake (dívida, ver abaixo).
5. 19:11 — presente-digital dormiu por ociosidade e liberou a porta;
   tarde demais.
6. 19:17:15 em diante — container acordado, saudável, invisível pro
   router (nenhum IP).

**Recuperação imediata** (2 comandos, sem recreate):
`docker network connect flux-vippers-dev_default flux-vippers-dev-php-1` +
`docker network connect flux-net ...` → app 200 direto e 200 público em
~1,1 s. **Fix de raiz** (`a68e4ba`, TRIO verde, 364 testes):
`override_yaml` passa a emitir `ports: !reset null` SEMPRE — parâmetro
`publicar_vite` removido. Nada no host consome a publicação: o roteamento
do vite (`vite_action`) e o check de vivacidade (`porta_tcp_viva`) vão
pelo IP do container na rede Docker, e o túnel aponta pro fluxd (grep no
config do cloudflared = zero matches pra vite/5173). O fix CUMPRE a regra
que o "O que NUNCA fazer" já escrita aqui embaixo ditava ("publicar
`ports:` de container de projeto") — o override é que a violava desde o
mesmo-origin.

**Deploy com backup e provas**: `git archive HEAD` → `~/flux-src` (sem o
pin de toolchain; VM builda com 1.99) → build incremental 47 s → backup
`/usr/local/bin/fluxd.bak-20261021-pre-5173` → swap atômico (`cp` +
`mv` rename no mesmo fs, sem Text file busy) → restart. Pós-deploy:
`/healthz` 200 (:7420), gate do zcode-api 401 sem token (ilesa), journal
sem erro. Overrides renderizados limpos com sed (backup `.bak-5173`) — e o
`flux up` seguinte foi compose NO-OP (hash estável), provando que o strip
bate com o render do novo fluxd. Recreate do vippers limpo: sem
publicação nenhuma (`Ports` só `80/443/2019` expostos), duas redes
anexadas de nascença, live religado pela cadeia normal (`live server já
ativo — pulando re-disparo`), site 200, zero WARNs em 10 min.

**Dívidas declaradas (não mexi — escopo)**:

- O wake loga "live server iniciado" mesmo com o start falhando — viola
  "nada silencioso" (visto às 19:02:01 com os starts de 19:01 mortos).
- A página `Failed` acusa "timeout de health" pra toda falha — deveria
  distinguir "sem rede/sem alvo" de health de verdade.
- O container do presente-digital dorme com a publicação velha na config;
  é inofensiva enquanto nada mais publica 5173, e o próximo
  `flux up presente-digital` re-renderiza limpo (recreate por hash).
- INFERÊNCIA não provada: o mecanismo interno do moby que pula o reanexo
  de rede (a classe de bug é conhecida; o rastro de zero `sbJoin` é FATO).

**O que NUNCA fazer** (novo, desta sessão): confiar em "Running+healthy"
como sinal de rede — healthcheck interno não enxerga container sem
endpoint; e nunca diagnosticar pelas mensagens da página `Failed` sem ler
o journal do dockerd.

## 21/10/2026 — feature: `flux redroom` — modo de contenção GLOBAL, entregue E ATIVADO (botão do pânico das CVEs "php2shell")

**O gatilho**: CVE-2026-109618/109619 (RCE não autenticada no núcleo do
PHP, CVSS 9.2, PoC público, patch de emergência no dia) contra a pilha
Laravel que mora na VM. Pedido do Gabriel: um comando que derrube o acesso
e sirva uma página bonita em HTML estático direto do Rust. No meio da
implementação ele fechou o escopo DUAS vezes: "n é só ao php, o redroom
derruba tudo, é generalista" e "n só ao dev — a rede flux inteira, local,
cai". Resultado: **ligado, o router do fluxd inteiro fica atrás da página**
— Cloudflare e LAN, host gerenciado ou não, painel público e rota de deploy
inclusos, nenhum container acordado ou proxyado.

**A exceção ÚNICA (decisão declarada no lugar dele)**: o Caddyfile prova
que `zcode-api-d.bitello.xyz` passa PELO router (`reverse_proxy
127.0.0.1:8080`) — redroom 100% geral mataria a API do Claude Code, contra
o "NUNCA derrubar" escrito no AGENTS.md. Sem resposta em 30 min (protocolo
de interação), decidi: `PROJETO_CONTROLE = "zcode-api"` em
`redroom.rs` é a única exceção — mesmo papel de `:7420`/`:7421` (listeners
próprios fora do router): na tempestade, as ferramentas que consertam a
tempestade ficam de pé. Tudo o mais cai igual. `flux redroom off` reverte
em segundos se ele quiser o corte absoluto.

**Como funciona** (`fc00e24` + `d4624d4`): flag `redroom` na tabela
`settings` (k/v, sobrevive a restart, sem migration); gate no topo do
`handle` DEPOIS do `decide()` (leitura pura — nenhum efeito colateral
antes daqui, precisa do host resolvido para a exceção); página HTML CONST
— 503 honesto, `no-store`, noindex SEMPRE, zero JS, zero asset externo;
`POST /redroom {on}` + `GET /redroom` atrás do gate de token (toggle vira
evento `warn`/`info` na trilha); CLI `flux redroom on|off|status` —
comando GLOBAL, sem contexto de projeto. `POST /__flux/beat` é rota real
e fica de fora de propósito (204 sem tocar container). Erro de leitura da
flag segue SEM contenção com `error` no log — a plataforma não vira refém
de falha transitória de banco.

**Deploy e provas (todas executadas, com números)**: TRIO verde local
(fmt + clippy `-D warnings` + 368 testes); scp dos 9 arquivos →
`~/flux-src` → `cargo build --release -p fluxd` na VM (26,5 s) → backup
`/usr/local/bin/fluxd.bak-20261021-preredroom` → `mv` (nunca cp — Text
file busy) → restart systemd → healthz ok. `flux redroom on` pelo CLI
release local. Provas: loopback na VM — `vippers-d` 503 HTML "MODO
REDROOM", host desconhecido 503, `zcode-api-d` respondendo CORPO REAL da
API (erro 400 de campos faltando = proxy vivo, não a página); caminho
completo do zcode-api pelo Caddy :443 → 401 do gate (autenticação
intacta); Windows via LAN (192.168.140.2) → 503 "MODO REDROOM"; **edge
público da Cloudflare de verdade** (172.67.145.90) — `djm-d` e `www` →
503 "MODO REDROOM". Trilha: evento `warn` do toggle + 10 accesses 503 em
10 min. Rollback do binário: backup acima; rollback do modo: `flux
redroom off`.

**O que NUNCA fazer aqui**: ligar o redroom e esquecer que o sleep
manager continua rodando — containers contidos dormem pelos timers
normais (sem `touch_interaction`), e é isso que se quer; "consertar" a
página com `meta refresh` (re-dispararia request contido); adicionar
segunda exceção sem virar const com racional no `redroom.rs` (hoje:
exceção = plano de controle, ponto).

## 19/10/2026 (parte 4) — feature: acordar religa o live de dev (vite volta com o site)

**Pedido do Gabriel** (após o diagnóstico "quando um dev dorme o vite
morre"): "A, e sim, é feature nova, já acabou a refatoração".

**O buraco (diagnóstico com prova)**: sono de dev = `docker stop`
(sleep.rs) — o vite morre com o container; o re-disparo do live morava
SÓ dentro de `subir_projeto` (`compose.rs`), e os braços de acordar do
router (`wake`/`ensure_awake`) nunca o chamavam. Quem abria o site
acordava o app servindo do build, sem HMR, até rodar comando na mão.
Nunca foi regressão — comportamento de sempre, preservado verbatim.

**A feature** (PRs #2 + #3, mergeados): o braço `Wait` do router chama
`compose::religar_live_pos_acordar` depois do wake — container app achado
pelos labels (regra `find_app_container`), projeto/service/IP do inspect,
spawn pelo MESMO caminho idempotente do up (`decidir_live`: hot + :5173
vivos = Pular). Trava global (`LazyLock<Mutex>`) serializa wakes
concorrentes — 2 checagens cruzadas nasceriam o 2º npm na 5174. Origem
dos eventos parametrizada (`up`/`wake`). Só `Env::Dev`. Erro NUNCA afeta
o request.

**O bug do 1º PR (pego na VM, não no trio)**: o religar buscava container
pelo NOME CRU (`vippers`) — o label é `com.docker.compose.project=
flux-{name}-{env}`; `find_app_container` voltava vazio e o no-op era
`tracing::debug`, INVISÍVEL. Foi `RUST_LOG=debug` no unit da VM +
re-disparo + journal que entregou: "sem container app — no-op". Fix: o
religar recebe `env` e monta o compose project pela fonte única
`compose_project` (a mesma conversão de wake/ensure_awake/sleep).
Lição dupla no diário: (1) no-op silencioso em nível debug = ponto cego
proposital — quando o no-op é o caminho SUSPEITO, o rastro tem que ser
info/event; (2) o trio local não executa engine: a primeira prova real de
feature que fala com Docker é na VM — orçar o ciclo deploy+debug desde o
começo.

**Smoke na VM (provas)**: `flux down` vippers → request na URL → eventos
scope `wake` ("disparando live server de dev (php)" → "live server
iniciado") → `public/hot` vivo apontando pro host → site 200 via vite
(1º hit 1,4 s, 2º 673 ms) → **exatamente 1 `npm run dev`** no container
(idempotência) → `RUST_LOG` de debug removido, fluxd reiniciado limpo.
Rollback: `fluxd.bak-20261019b`.

## 19/10/2026 (parte 3) — validação runtime TOTAL autorizada: CLI inteiro, fluxd deployado na VM, regressão verde

**Ordem do Gabriel**: "n to usando o flux meu, pode fazer tudo e VC deve
testar tudo que já tinha antes e garantir que TUDO ta funcionando na versão
nova". Sandbox = djm (dormindo, sem uso); zcode-api só leitura (é a API
desta conversa); vippers só o toggle live (idempotente).

**CLI novo (release merged) — matriz completa, tudo que existia antes**:
`status` nos 3 projetos ✓ · `ps` fora/dentro ✓ · `sync status` com sessão
REAL (flux-vippers: alpha 6812/beta 6883, 71 pendências) ✓ · `logs --tail`
em container morto ✓ · `logs -f` (SSE) preso até o timeout matar
(rc=124=correto; o "exit 0" da 1ª tentativa era ruído do `head`) ✓ ·
**`up` no djm: ciclo completo** — wake pollado 174 s, silêncio de árvore
(rodada 1/3), 46 migrations, awake com lease, "pronto" ✓ · `exec` exit 0 E
exit 42 repassado ✓ · `exec php -v` ✓ · **`build`: 3 m 08 s, vite na VM,
[4/4] exit 0** (1ª tentativa bateu no erro honesto do scanner de
estabilidade: `homepage.blade.php` deletado sem commit no repo do Gabriel —
comportamento idêntico ao binário velho, movimento verbatim; testei o resto
restaurando o arquivo de HEAD e re-deletando: estado líquido idêntico) ·
**`env pull`+`push` roundtrip: md5 da VM idêntico antes/depois**
(3365 bytes; draft local dele com backup e restaurado) ✓ · `live OFF`→`ON`
no vippers: toml NET-ZERO (md5 igual), bak ciclando ✓ · `live` em projeto
sem [dev] (djm): erro honesto ✓ · `token generate`: token gravado, auth dos
OUTROS projetos intacta (token é por projeto) ✓ · `vm ssh`: interativo por
design (sem BatchMode; sem TTY não roda daqui) ✓ · `down` devolve djm ao
estado inicial (containers exited) ✓. Armadilha que voltou a morder:
`flux build | tail` reportava exit 0 com erro — o pipe engole o exit code
(já estava na lista NUNCA; medi sem pipe: exit 1 real).

**Deploy do fluxd refatorado na VM**: tar do workspace → `~/flux-src`
(sem o pin de toolchain — VM tem rustc 1.99 e já buildava) →
`cargo build --release -p fluxd` em 25 s → **backup
`fluxd.bak-20261019` → stop → mv (não cp, Text file busy) → start**.
`systemctl is-active` = active.

**Regressão pós-deploy — tudo verde**: API :7420 via túnel responde pros 3
projetos ✓ · **painel :7421** (bind 127.0.0.1 por design — o 000 do curl
direto era expectativa errada minha, o WARN do próprio log é a doc):
login POST 303 (Argon2), dashboard 200, `/observe` 200 com dados "24 h",
`<meta noindex>` presente ✓ · **página de espera REAL capturada pela
internet**: `https://djm-d.bitello.xyz/` com djm dormindo = **200 +
`x-robots-tag: noindex, nofollow, noarchive` + branding** — o R4 move pra
SIM na matriz ✓ · 404 brandiado de host desconhecido (404 + "Flux") ✓ ·
WAF path scan pela internet: **403** ✓ · zcode-api: HTTP 200 dormindo
(HTTPS 000 = esperado — host LAN-only é HTTP-only, sem TLS) ✓ · SSE de
logs contra o fluxd NOVO: stream preso 10 s (rc=124) ✓ · sessão do Claude
Code (que passa pelo zcode-api) viva o tempo todo, inclusive durante o
restart do fluxd ✓.

**Estado final**: CLI e fluxd na versão refatorada, validados ponta a ponta
em runtime. Master ainda sem a refatoração (PR #1 aguarda revisão). djm de
volta dormindo como estava; sessão mutagen `flux-djm` criada pelo up (estado
normal pós-up). Rollback do fluxd: `cp /usr/local/bin/fluxd.bak-20261019`.

**O que NUNCA fazer** (novas entradas): testar exit code atrás de pipe
(`| tail`/`| head` engolem — medir sem pipe ou PIPESTATUS); curl no painel
direto no IP da VM — ele binda loopback, entrar por túnel ssh.

## 19/10/2026 (parte 2) — merge do master + binário do dia a dia atualizado, branch pushada

**Ordem do Gabriel**: "pode dar merge, pode dar push".

**Merge `master` → `audit/modularizacao`**: 2 conflitos, ambos resolvidos —
`router.rs` (o `NOINDEX` que o master tinha no local virou
`crate::ui::NOINDEX` no L4.4; só `WAKE_HOLD_TIMEOUT_SECS` entra, com a nota;
o hold de API do `cbfe02f` e a refatoração convivem — config.rs auto-mergeou:
api_hold + image_guard removida são regiões distintas) e `PROGRESSO.md`
(união dos diários). TRIO verde pós-merge: 215 testes no fluxd (+1 do
api_hold do master), 36 no flux-cli, 24+12 na ponte do sync.

**Binário do dia a dia ATUALIZADO**: `cargo build --release` no código
merged (16,5 s) — o shim `~/bin/flux` agora roda refatoração + api_hold.
Smoke com o shim: `flux status` no zcode-api (parseia api_hold), `flux ps`
fora de projeto e `flux status` no djm — saída idêntica à de antes.
O `fluxd` da VM SEGUE no binário de master (deploy é passo separado, não
pedido).

**Push**: branch `audit/modularizacao` pushada para o origin (primeiro push
— 68 commits locais). Master local e remoto INTOCADOS: landar a refatoração
no master é a próxima decisão, depois de o Gabriel validar no uso.

**PR #1 aberto** (audit/modularizacao → master) — o ci.yml não dispara em
push de branch qualquer (`on: push: branches: [main, master]` +
`pull_request:`), então o PR é o gatilho do CI. 1ª rodada VERMELHA no `fmt`:
o step `dtolnay/rust-toolchain@stable` instala clippy/rustfmt no STABLE, o
rustup vê o `rust-toolchain.toml` (pin 1.92.0, L0.1) e baixa a pinada SEM
componentes — `cargo-fmt is not installed`. Fix: os 2 steps do ci.yml
passam a `@1.92.0` (mesma versão do pin). **2ª rodada 100% VERDE: job
`test` ✓ e job `test-engine` ✓** (os 3 testes gated de Docker rodaram no
dind do CI pela primeira vez na história do repo). Falha pré-existente do
CI no MASTER desde 18/10 (21 s, mesmo drift de rustfmt) — o pin da branch
conserta; o merge do PR apaga o vermelho.

## 19/10/2026 — L7.2–L7.5 fechados: refatoração 41/41, plano EXECUTADO POR INTEIRO

**Pedido do Gabriel**: "ent pode ir com tudo" — os 4 passos pendentes
(mecânicos, documentados como follow-up de sessão dedicada).

**Como rodou (a lição das 2 tentativas revertidas virou método)**: um
domínio por vez, commit por módulo (o plano v1 já mandava: "um commit por
módulo"), trio completo a cada commit. Script por domínio
(`Temp/l72d.py`): fatia os símbolos por brace-matching, copia o bloco de
`use` INTEIRO como superset (o excedente sai com `cargo fix --all-targets`)
e distribui os 15 testes inline por mapa de nomes EXPLÍCITO (nada de
fuzzy por substring — causa de erro silencioso). Consertos por classe de
erro, todos declarados: caminhos inline `tunel::`/`api::` viram
`crate::...` (módulo filho não resolve a raiz); `pub(crate)` em tudo que
viajou; nenhum `pub` além de `pub(crate)` (aceite cumprido).

**L7.2 (10 commits)**: `main.rs` 2483→462 l. — `comandos/{up,ciclo,logs,
sync_cmd,build,watch,env_cmd,live,tokens}.rs` + `mod.rs`. main() e a
árvore clap ficam; 15 testes viajam com seus domínios (up 4, logs 5,
tokens 2, build 2, live 1, sync_cmd 1). Emenda v2 no mesmo passo: doc do
main.rs declara a EXCEÇÃO real (3 rotas ssh→docker: build flock, live OFF,
container_do_servico) e a convenção `flux-{name}[-{env}|-@{slug}-{env}]`
vira contrato registrado nos 4 pontos (sync.rs, ciclo.rs, watch.rs, live.rs).
**L7.3**: `ssh_util.rs` — `ssh_alvo()` + `ssh_vm()` com os flags fixos; os 9
sites só passam comando remoto e stdio; `vm_ssh` FORA de propósito
(interativo quebra com modo batch); túnel :7420 mantém flags próprios de
longa vida. `env_ssh_alvo` sai de cena. **L7.4**: `sync.rs` (1292 l.) →
`sync/{mod,spec,estabilidade}.rs` — directory/mod.rs (formato OBRIGATÓRIO
da ponte `#[path]`); `git diff main.rs` VAZIO; superfície `sync::*
preservada por re-export COM `#[allow(unused_imports)]` (em crate binário,
`pub use` sem consumidor interno é "unused" — o allow é o CONTRATO da
ponte, não concessão; o `cargo fix` comeu os re-exports 2× até o allow
entrar); VM_USER/VM_HOST ficam em mod.rs (fonte única L2.5), spec.rs usa
`super::` — `crate::` quebraria o compile standalone; helpers de teste
`git_disponivel`/`repo_temp` moram em estabilidade (servem os DOIS grupos —
o plano presumia spec, ranges velhos); sync_tests diff = só a linha do
`#[path]`; 24 externos + 12 internos, mesma contagem. **L7.5**: bloco de
testes do `api.rs` (mock do fluxd + 14 testes) → `api/tests.rs`; produção
fica em 730 l.; layout `foo.rs + foo/tests.rs`, acesso privado preservado
por descendência.

**Smoke read-only (binário debug, release do shim intocado)**: `flux ps`
fora de projeto lista os containers do djm; `flux status` dentro do djm
idêntico ao de antes; `flux sync status` fora erra com a mensagem certa;
fora de projeto o aviso do contexto herdado sai e o erro lista os
registrados. **Divergência mapeada (não é regressão)**: o binário da branch
rejeita `api_hold` no flux.toml do zcode-api — `cbfe02f` (api_hold) está no
MASTER e NÃO na branch: o fork da `audit/modularizacao` é anterior ao
trabalho do zcode-api. O delta 19/10 do plano já avisava ("re-ler
router.rs e config.rs"). Prova: o shim (release, build do master) parseia o
mesmo flux.toml sem erro. **Antes de landar a branch: merge do master
(NÃO rebase — 60+ commits locais)**; conflitos esperados em config.rs e
router.rs (o hold de API e o image_guard removido moram nos mesmos
arquivos).

**Erros meus registrados**: 1 commit saiu com `cargo fmt --check` vermelho
(encadeei o gate com `;` em vez de `&&`) — corrigido no commit seguinte e
o trio desse commit está integralmente verde; a armadilha do `grep -c`
(0 match = exit 1) quebrou 2 cadeias de gate — já estava na lista "o que
NUNCA fazer" e voltou a morder.

**Estado final**: 41/41 passos do plano v2 executados, 24 commits nesta
sessão (9 domínios + emenda doc + ssh_util + sync split + api tests + fmt),
TRIO 100% verde no último commit. Zero push. VM intocada. Arquivos >
1000 l. que SOBRAM são os coesos que o plano manteu de propósito
(observe.rs, state.rs, ciclo.rs do fluxd, deploy/edge/waf/router).

**O que NUNCA fazer**: encadear gate com `;` (o commit passa com fmt
vermelho); confiar no `cargo fix` para preservar re-exports usados só por
target externo (em binário, `pub use` sem consumidor interno é removido —
allow explícito); mapear teste por substring do corpo (doc-comment mentindo
o destino); parsear `pub(crate)` com regex de `pub ` (o sufixo quebra o
match — foi o bug silencioso do primeiro split do sync).

## 18/10/2026 (parte 9) — execução da refatoração: 37/41 passos, TRIO+G verdes, VM clone para teste

**Pedido do Gabriel**: "vai com tudo" — executar o plano, subindo uma CÓPIA
da VM para teste (nada de derrubar o que estava em uso).

**Infra de teste**: VM `FluxTest` clonada ao vivo da `Flux` (snapshot
`pre-clone-test` tirado e APAGADO — regra snapshot), NIC2 (host-only .2)
desconectada — zero colisão de IP; ssh via `natpf1` 127.0.0.1:2223; dockerd
tcp no loopback do guest (:2375); túnel ssh `-L 127.0.0.1:2375` no host.
Gate **G** (`FLUX_DOCKER_URL=tcp://127.0.0.1:2375`) vivo pela primeira vez.

**Baseline (3 commits de estilo)**: fmt/clippy estavam vermelhos no master
SEM mudança de código (rustfmt 1.92 divergiu do stable do último CI) — prova
viva do L0.1. Corrigidos como commits separados antes de qualquer movimento.

**Passos executados (cada um = 1 commit, TRIO verde local; G onde exigido)**:

- **L0** (4/4): L0.1 `rust-toolchain.toml` pin 1.92.0; L0.2 job
  `test-engine` (dind + FLUX_DOCKER_URL, suíte completa — os 3 testes
  gated de engine rodaram DE VERDADE no clone: 12s/2s/12s); L0.3 mutagen
  0.18.1 pinado com checksum — o gate EXPOSIU o gap `.gitignore` (spec
  02:67 promete `respectGitignore`, `create_args` nunca mandou o flag desde
  F2) e a poluição de sessão órfã entre testes (spec 02 registrada,
  `spec_local` termina sessão órfã antes de criar); L0.4 noindex em toda
  resposta de dev (página de espera, 503 JSON, robots.txt).
- **L1** (8/8): Busy morto, db.rs→migrations.rs, sha2 fora, hash_path
  privado, Causa removida, docs verazes (parse_created_id, ponte #[path]),
  raiz de projetos → paths.rs.
- **L2** (6/6): `nomes.rs` contrato único (5 cópias → 1), image_guard
  removida (config global da VM conferida no clone: chave ausente), regra de
  hosts em host.rs, wizard usa Framework::from_str + round-trip de TOML,
  VM_HOST/VM_USER fonte única em sync.rs (inversão: a ponte #[path] exige
  sync.rs autossuficiente).
- **L3** (4/4): listagem por label FONTE ÚNICA (docker::listar_label, erro
  propaga — declarado); DockerSource delega consultas ao SqliteSource;
  exec container UNIFICADO (docker::exec_no_app, ExecSpec com as diferenças
  deliberadas como campos; db ganha teto 4 MiB); registro pós-up warna
  falha (nada silencioso).
- **L4** (5/5): XSS latente nos valores interpolados (wait/failed/
  branch_missing); croma público DONO ÚNICO pages.rs; esc do painel delega;
  ui.rs com NOINDEX/CSS_ADMIN (a cópia que "era verbatim" já tinha
  divergido); render_monitor 264→33 l. em 4 fn.
- **L5** (6/6): sweep.rs (política de tick fora do composition root);
  erro/garante_projeto FONTE ÚNICA (api.rs, cópias em ciclo+deploy fora);
  gate 09 em api/auth.rs; regra F9 caracterizada em docker.rs
  (rotulo_dev puro 3 ramos + probe injetável); montagem de proxy única
  (wire-format ws preservado); cooldown pós-acordar fn única.
- **L6** (3/3): bluegreen.rs (domínio blue-green, 2 consumidores por
  caminhos distintos); classificar_de pura (teste exercita a REGLA REAL, a
  cópia foi apagada); panel.rs → painel/{mod,leitura,formato,paginas,tests}
  (CONSULTA × APRESENTAÇÃO separadas; curva dividida contagem/SVG).
- **L7** (1/5): L7.1 contexto.rs ✓. L7.2–L7.5 (comandos/ por domínio,
  ssh helper, sync submódulos, api tests) — mecânicos, ficam para a próxima
  sessão (a extração L7.2 foi tentada e revertida por volume de acerto de
  imports; o algoritmo está correto, o volume é grande demais para
  uma passada).

**Estado final (19/10, fechamento)**: 51 commits na branch
`audit/modularizacao` — **37 dos 41 passos do plano v2** (L0–L6 e L7.1;
contagem corrigida 19/10: "30/34" contava só os commits com tag literal
`refactor(L*)` — L0 veio como ci/test, L4.1 como fix, L1.6/L1.7 como docs;
"34" era a frase da revisão v2 tomada como total) + 3 baseline de estilo +
docs/specs/diário; 59 arquivos, +5613/−3428. TRIO local + gate G (via clone)
100% verdes no último commit de código (L7.1, 92778dd). Zero push. VM
original INTACTA e rodando. Clone `FluxTest` desligado e APAGADO no
fechamento (regra: infra de teste não sobra) — 45 GB liberados em
E:\flux\vms, zero snapshot restando em qualquer VM.

**O que NUNCA fazer**: confiar no pipe `cargo ... | tail` para exit code
(engole falhas de compile/clippy — usar `bash trio.sh` com pipefail ou
PIPESTATUS); aplicar L7.2 de uma vez (o split por domínio exige
compilação iterativa arquivo por arquivo); esquecer de APAGAR snapshots
da VM clone (regra: quem tira, apaga).


## 18/10/2026 (parte 8) — auditoria de modularização multiagente: 41 propostas revisadas e plano P0–P3, sem tocar código

**Intenção** (pedido do Gabriel): auditoria completa do repo contra o
anti-monolito (a fase de planejamento da spec 19), rodada como workflow
multiagente em branch separada, com a VM intocada.

**Como rodou**: workflow `dwfrun-2f9bbdc8`, 19 subagentes — 7 auditores por
domínio (núcleo fluxd, rede, painel/observabilidade, dados/db, CLI,
flux-common, testes+CI), 9 focos dedicados aos arquivos acima de 1000 linhas,
1 mapeador de dependências, 1 revisor independente (Agente G da spec) e 1
editor do plano; 17 em paralelo. Cobertura conferida por gate determinístico:
51/51 itens in-scope auditados (44 `.rs` + manifestos/CI).

**Entrega**: `docs/refactoring/` com 7 documentos (1569 linhas) — README,
inventory, file-audit, architecture-findings, dependency-map, execution-plan
(o plano canônico: 8 lotes, cada passo com evidência `path:linha`,
movimento origem→destino, testes de regressão, validação com os comandos
reais do `ci.yml`, risco, esforço e aceite) e coverage-manifest. 41 propostas:
36 aprovadas, 5 ajustadas pelo revisor, 0 rejeitadas.

**Teses centrais**: o grafo de crates é um DAG sadio; `decision.rs` e
`state.rs` têm fronteiras exemplares e ficam únicos (igualmente `observe.rs`).
O ganho real está em: (1) ativar os 3 testes gated de Docker que PASSAM
VAZIOS no CI — `ci.yml:26-27` roda `cargo test --workspace` sem
`FLUX_DOCKER_URL` e os testes retornam cedo sem ela
(`docker_integration.rs:14-17`, `sleep_integration.rs:14-21`,
`schema_integration.rs:12-19`) — único P1 do plano; (2) deduplicar o que já
divergiu em silêncio (validador de nome de projeto em 5 cópias, CSS/esc do
croma, consultas SQLite copiadas no DockerSource); (3) 4 splits justificados:
`flux-cli/main.rs` (2574), `panel.rs` (1985), `compose.rs` (1383),
`flux-cli/sync.rs` (1286).

**Registro de segurança (inferência, sem fix)**: `waf.rs:174-179` aceita
`cf-connecting-ip` de qualquer origem e ele vence XFF/ConnectInfo — cliente
com HTTP direto ao Caddy poderia forjar IP da allowlist LAN; a exploração
depende de topologia (binds 127.0.0.1 em `lib.rs:172-174`, cloudflared
sobrescreve o header no túnel). Documentado no plano, decisão com o Gabriel.

**Estado**: branch `audit/modularizacao`, nada em `master`, nada na VM,
`git status` provou que só `docs/refactoring/` surgiu. Próximo passo natural:
executar o plano lote a lote (cada lote deixa o repo compilando e testando).

**O que NUNCA fazer**: split cosmético por contagem de linhas (o revisor
derrubou/ajustou os que não pagavam o custo); mover código sem teste de
caracterização antes; executar proposta sem ler o veredito e o lote de que
ela depende no execution-plan.

## 18/10/2026 — zcode-api no flux (LAN-only, sem Cloudflare) + RAM 6,5 GB + hold de API

**Pedido**: subir o zcode-proxy (`TriDefender/zcode-api`) DENTRO do flux na VM,
exposto pro PC só na LAN; dormir podendo, mas dormir = demorar pra responder,
nunca recusar (IDEs quebram); acordar rápido; responder no formato Anthropic;
+500 MB de RAM; spec atualizada depois da migrate; após isso, VM congelada
até ordem.

**Entregue**:

- **Patch `feat(fluxd): [sleep] api_hold`** (default OFF — nenhum projeto
  muda sem a flag): projeto dormindo/subindo com `api_hold = true` no TOML NÃO
  devolve página de espera/503; o router (`router.rs`) segura a request,
  emite `docker start`, polla estado + porta TCP (mesmo probe do live) e
  re-decide; teto de 90 s e fallback honesto. 34 (common) + 222 (fluxd, 2
  testes novos) verdes no host.
- **Projeto `zcode-api`** (`Documents/Projetos/zcode-api`, repo próprio:
  `33a9b15`+`fd92398`): imagem `ghcr.io/tridefender/zcode-proxy:latest`,
  `provider: zai`, `plan: coding-plan` (expõe `/v1/messages` formato
  Anthropic → `api.z.ai/api/anthropic`), `[sleep] idle_minutes = 10,
  api_hold = true`, health `/health`, sem `ZCODE_PROXY_API_KEY` (LAN-only —
  chave quebraria o health probe do flux, ver NUNCA fazer). Secret de
  credenciais em `.env` (gitignored, `flux env push`).
- **RAM 6144 → 6644 MB** (`modifyvm` com a VM desligada; poweroff→modifyvm→
  start). Spec 01 atualizada.
- **Caddy**: bloco `http://zcode-api-d.bitello.xyz → 127.0.0.1:8080`
  (HTTP puro, LAN-only; `cloudflared` segue inativo). Wildcard HTTPS e os
  demais hosts intocados (`vippers-d` continua 308 → HTTPS, controle OK).
- **fluxd novo deployado** na VM (41 s de build; backup
  `/usr/local/bin/fluxd.bak-20261018-preapihold`) e `flux.exe` rebuilt no
  host (precisa parsear `api_hold`).
- **Hold provado em runtime**: request com o projeto em crash-loop segurou
  exatamente os 90 s do teto e caiu no fallback (200 página de espera — o
  cliente curl era browser). Journal: `hold: porta de zcode-api
  (172.21.0.2:8080) não abriu em tempo — segue fluxo normal`.

**Resolvido na sequência (mesmo dia)**: OAuth `auth login zai` concluído;
credenciais em `/srv/flux/secrets/zcode-api/credentials.json` — **fora da
árvore de sync**: arquivos que nasciam no bind `./dados/credenciais` sumiam
em segundos (3 probes: escreve no container → some do host; sessão mutagen
sadia e sem propagar; causa raiz não perseguida até o fim — suspeito
mutagen, FATO = dir sincronizado não é storage de segredo). **Wake medido
com o hold real**: `docker stop` → request pelo chain Caddy→fluxd→proxy →
HTTP 200 em **0,85 s (frio) / 0,84 s (morno)**; acordado, `/health` = 34 ms.
`POST /v1/messages` respondeu **200 em formato Anthropic** (`type: message`,
thinking, usage) com `glm-5.3-flash` em 3,4 s; `/v1/models` lista 11 GLM.
Uso pelo IDE: **Claude Code CLI conectado e provado** — hosts do PC com
`192.168.140.2 zcode-api-d.bitello.xyz` (entrada elevada, UAC) e
`~/.claude/settings.json` com `env.ANTHROPIC_BASE_URL=http://zcode-api-d.bitello.xyz`,
`ANTHROPIC_AUTH_TOKEN=zcode-lan-local` (proxy não valida), main
`ANTHROPIC_MODEL=glm-5.3` (sonnet/opus mapeados idem) e haiku/small =
`glm-5.3-flash`; `claude -p "responda apenas: ok"` → **`ok`** (aviso
cosmético de contexto desconhecido — assume 200k). Nota: `claim` automático
do proxy falha preview com `(3001) parameter error` e re-tenta em 600 s —
erro do endpoint de promoção upstream, sem impacto no proxy.

**Janela de contexto configurada (19/10)**: docs do Claude Code
(`code.claude.com/docs/en/model-config`) + docs do z.ai: GLM-5.3 = **1M de
contexto / 128K de saída**; glm-5.3-flash = 300K. Fix: env
`CLAUDE_CODE_MAX_CONTEXT_TOKENS=1000000` no `settings.json` (vale pra IDs
custom, que não começam com `claude-`) — o aviso de "assumes 200k" sumiu;
resta só a tag `[claude-code:unrecognized_model]` (reconhecimento, sem efeito).
Sufixo `glm-5.3[1m]` também funciona ponta a ponta (testado).

**Verificação a pedido do Gabriel (19/10) — teto real medido na API**: a
doc do z.ai lida DIRETO (não snippet) confirma 1M/128K pro 5.3; e o próprio
upstream DECLARA o teto no erro 1210: `max_tokens ... 限制数值范围[1,131072]`
— **131072 aceito e 200000 rejeitado, no glm-5.3 E no glm-5.3-flash**
(128K da doc = 131072 binário). Com o cap do flash conhecido e IGUAL,
`CLAUDE_CODE_MAX_OUTPUT_TOKENS=131072` setado e testado — ganho real pro
5.3 always-thinking (thinking conta no `max_tokens`; o 1º teste cortou no
`max_tokens=16`). Contexto de 1M NÃO foi testado de verdade (1M de input
queima cota) — é claim da doc. Se o Gabriel viu 300K, era o CONTEXTO do
flash; 200K é o default do Claude Code pra modelo desconhecido.

**Doc complementar (19/10, ok do Gabriel)**: `flux.toml.example` documenta
`[sleep] api_hold` (`258db66`); spec 03 ganhou o padrão "host LAN-only sem
Cloudflare = bloco `http://` por host no Caddy" com a prova do não-vazamento
(`973b177`); plano da auditoria (`audit/modularizacao`) ganhou seção
"Delta 19/10" registrando o código pós-auditoria — `api_hold` no
`router.rs`/`config.rs` — e que nenhuma proposta ficou obsoleta (`15c40c2`).

**Slots de modelo por esforço (19/10, pedido do Gabriel)**: haiku =
flash+low, sonnet = flash+high, opus = flash+max, principal = glm-5.3 (o
upstream defaulta `max`). Como os 3 slots compartilham o mesmo modelo
upstream, virou **patch no proxy** (fork `Projetos/zcode-proxy-fork`,
commit `43799ea`): sufixo no nome do modelo (`-low/-min/-high/-max`) é
tirado e injetado como `reasoning_effort` no body (campo do endpoint
Anthropic do z.ai; cliente ganha se mandar o campo; rollback
`ZCODE_PROXY_EFFORT_SUFFIX=off`). 44 testes do transform verdes; imagem
`zcode-proxy:effort` buildada na VM (`/srv/flux/build/zcode-proxy`, FORA da
sync); `settings.json` com os 4 slots; provado por curl (low/max, log
`[effort]` no container) e `claude -p` → `ok`. Patch arquivado em
`Projetos/zcode-api/patches/` (`630ab1f`). Atualizar o fork upstream =
re-aplicar patch → rebuild → recreate.

**O que NUNCA fazer**: confiar em diretório vazio na sync — mutagen não cria
dir sem arquivo, e bind mount de dir inexistente falha com `OCI runtime
create failed` (por isso o `.gitkeep` em `dados/credenciais/`);
`systemctl reload caddy` com `admin off` no Caddyfile (reload usa a API
`:2019`, que está morta — usar `restart`, ~1 s de interrupção); subir
`ZCODE_PROXY_API_KEY` sem antes resolver o `/health` que o fluxd sonda sem
credencial (401 → projeto eternamente "falho" no painel); `flux env push`
antes do diretório do projeto existir na VM (o push não cria pasta);
**guardar segredo dentro da árvore sincronizada** (arquivos novos sumiram —
segredo morre em `/srv/flux/secrets/`, fora do sync).

## 18/10/2026 (parte 7) — redirects estáticos de host: entregues e DESLIGADOS no mesmo dia

**Intenção** (pedido do Gabriel): DNS de `bitello.xyz` e `www.bitello.xyz`
apontados pro túnel — o flux responderia 302 pro GitHub dele
(`https://github.com/gabrielbitello`) em vez do 404 brandiado.

**O que foi construído e revertido**: commits `cc791b1` (feat) + `aa01c61`
(diário), revertidos por `9517331`/`b99e104`. `[redirects.hosts]` no config
global: map host → destino, consultado pelo router ANTES da decisão de
projeto, `302` + `Location` com `Cache-Control: no-store` (302 de propósito —
trocar destino não fica preso em cache de browser). 4 testes novos, 34
(flux-common) + 208 (fluxd) verdes, deployado, www provado pela internet.
O código continua no histórico (`cc791b1`) — religar é revert do revert +
seção no `/etc/fluxd/config.toml` + restart.

**Por que desligou**: o apex `bitello.xyz` responde **200 com 0 bytes e sem
Content-Type em qualquer path** e o journal do fluxd prova que a request
NUNCA chega na VM (probe + `journalctl` no mesmo minuto, zero registro).
As entradas do túnel estão iguais às do wildcard (`https://192.168.140.2:443`
— Gabriel conferiu no painel), então o record DNS do apex aponta pra OUTRA
coisa (túnel velho com `http_status:200` ou Worker route — decidir exige o
painel CF, e ele não podia mexer na hora). Com só o www redirecionando, o
estado ficava inconsistente; pedido dele: desfazer. VM restaurada dos
backups (`fluxd.bak-20261018-redirects` volta a ser o binário vivo; binário
com a feature salvo em `~/fluxd.com-redirects-20261018`; config
`config.toml.bak-20261018` restaurado). Smoke pós-revert: www 404,
vippers-d 200.

**O que NUNCA fazer**: assumir que "apontar o DNS no painel" ligou o caminho
até o fluxd — o record do apex era coisa distinta do túnel editado; provar
sempre com probe externo + journal no mesmo instante. E `cp` em binário em
uso é `Text file busy`: deploy de fluxd é `mv` (inode troca, processo vivo
continua no arquivo velho).

## 18/10/2026 — fix da coleta de migrations (estado não mente mais sobre arquivo fora da sync) + reparo real da homolog vippers

**Intenção** (pedido do Gabriel): durante o reparo da homolog do vippers
(CMS) ele aprovou o fix do buraco apontado na investigação — o `[6/6]` do
`flux up` coletava `database/migrations/*.php` do disco LOCAL sem filtrar
`extra_ignore`, e o fluxd gravava hash de migration "aplicada" que o
`php artisan migrate` nunca via (o arquivo não sincroniza).

**Resultado real**: commit `44f7373`. `coletar_migrations` recebe agora o
mesmo `extra_sync` da janela de estabilidade e filtra com o matcher que já
existia (`caminho_ignorado`, promoted a `pub(crate)`); helper puro
`filtra_migrations_ignoradas` para testar sem chdir. 85 testes do
`flux-cli` verdes (teste novo: `coletor_filtra_migrations_fora_da_sync`),
clippy limpo. Efeito colateral esperado: projeto que JÁ tinha hash fantasma
gravado passa a ver o aviso único "migrations apagadas do disco (estado
mantém hash)" no próximo `up` — o estado mantém o registro, só deixa de
mentir para o plano.

**Contexto do reparo** (ops na VM, sem mudança no repo): homolog vippers
voltou com `DB_CONNECTION=mariadb` (o `.env` da VM tinha `mysql` e as
migrations espaciais caíam no ramo MySQL-only), database/user `vippers`
criados no `flux-db` na mão, `storage/framework` recriado (GLOBAL_IGNORES
nunca sincroniza), 3 migrations de view `professional_lives` com
`LEFT JOIN LATERAL` impossíveis em MariaDB (registradas sem executar —
decisão pendente: flux-db MySQL 8.4 ou reescrever as views), seed completo
com `memory_limit=512M`, `npm ci` + build (44,7 s) e sessão de sync
recriada com os 15 ignores. O `flux.exe` do host estava 3 dias velho
(14/10) — rebuilt; shim `~/bin/flux` aponta `target/release`.

**O que NUNCA fazer** (reforçado por esta sessão): confiar em
`mutagen sync list` sem `-l` para verificar ignores (o formato curto omite
a seção `Ignores:` inteira); editar `vite.config.js` no Windows esperando
que chegue à VM (o overlay é cópia manual — os overlays do vippers e do
vipa foram reescritos em 18/10 para o design same-origin, com hostname
próprio de cada projeto); testar arquivos descartáveis dentro de
`/srv/flux/projects/{name}` FORA dos ignores — a sessão one-way-replica
DELETA arquivo que existe só na réplica (comeu 3 probes de vite até
entender; o lugar seguro é dentro de `node_modules/`).

## 18/10/2026 (parte 2) — live same-origin no host -d: proxy de paths do vite + túnel websocket do HMR

**Intenção** (pedido do Gabriel): matar o desenho cross-origin
(`vite-{name}-d.bitello.xyz`, `hmr: false`, cors por projeto) — ele pediu
"o mesmo método do -d dos devservers": vite exposto no MESMO domínio, com
HMR de verdade. Sintoma que motivava: live ligado = CSS parcial +
Alpine/Livewire quebrado (os dropdowns do Filament perdiam posicionamento);
desligar = voltava.

**Resultado real**: commit `5993487`, deployado na VM (backup
`fluxd.bak-20261018`). No router, quando `public/hot` existe (contrato do
Vite: nasce com o dev server, o wrapper do compose apaga na morte), os
prefixos `/@vite /@id /@fs /node_modules /resources` do host `-d` vão para
a :5173 do MESMO container; rotas do Laravel, Livewire e `public/` seguem
no frankenphp. Pedido com `Upgrade` usa `forward_ws`: headers de upgrade
preservados, 101 do upstream devolvido ao servidor e túnel
`copy_bidirectional` em task própria — o client legacy do hyper-util já
conecta com `with_upgrades`, nenhuma flag nova. 204 testes do fluxd
verdes (2 novos). Overlays do vippers e do vipa reescritos: `origin` = o
próprio host -d, `allowedHosts: true` (o proxy reescreve Host; o gate
público é o fluxd+WAF), `hmr.path = /@vite/ws`.

**Verificado ao vivo**: hot file = `https://vippers-d.bitello.xyz`; HTML
emite URLs same-origin (`/@vite/client`, `/resources/**`); `/@vite/client`
200 pela Cloudflare; handshake ws **101 ponta a ponta** (CF → Caddy →
fluxd → vite) com o subprotocolo `vite-hmr`; `GET /` continua no
frankenphp. O que o smoke NÃO cobre: HMR dentro do browser logado no
Filament — validação visual do Gabriel.

**Armadilha do caminho**: o `ws` do vite recusa handshake SEM
`Sec-WebSocket-Protocol: vite-hmr` DESTRUINDO o socket em silêncio (curl
sem o header = pendência etária, sem resposta) — qualquer teste de
handshake precisa do header. E o `mutagen` one-way-replica come arquivo
novo na réplica (ver "o que NUNCA fazer" acima).

**Pendências**: 1) testar HMR real no browser (hot update, Livewire
morph); 2) host legado `vite-{name}-d` segue existindo apontando :5173 —
candidato a remover num futuro commit (nada depende mais dele); 3) o
`serve` do fluxd usa `axum::serve` (com upgrades) — se um dia trocar por
conn manual, lembrar do `.with_upgrades()`.

## 18/10/2026 (parte 3) — public/{css,js,fonts} volta a sincronizar: ignorado ≠ commitado

**Intenção** (pedido do Gabriel): "deixa só o public/build/, todo o resto
do public vai" — endossando o diagnóstico do bug do Filament (404 em
`/js/filament/**`): os 60 assets publicados commitados no repo
(`filament:assets` + `js/app/money-script.js`) moravam em diretórios da
`GLOBAL_IGNORES` e nunca chegavam à árvore nova da VM. A referência dele
para o desenho certo = deploy hml do vippers: imagem com `COPY . .`, repo
inteiro baked — nada de sync ignorando diretório commitado.

**Resultado real**: commit `f29ebfc`. `GLOBAL_IGNORES` perde
`public/fonts/`, `public/css/`, `public/js/`; fica `public/build/` para o
artefato do vite (mesmo contrato da spec 02: nunca sincronizar build).
Teste verbatim atualizado; 85 testes do flux-cli verdes; sessão do
vippers recreada (`mutagen sync terminate` + `flux up`) — `mutagen sync
list -l` confirma 7 globais + 5 extras, `app.js` 200 pelo domínio público.
Lição registrada na spec 02: **ignorado ≠ commitado — repo trackeado é
fonte da verdade e sincroniza; gerado em `public/build/` fica fora**.
Sessões de sync vivas só pegam a lista nova recriadas (congela na
criação) — vale para presente-digital e demais projetos.

## 18/10/2026 (parte 4) — vendor/ ancorado na raiz: o tema blade do vippers nunca tinha sincronizado

**Intenção** (pedido do Gabriel): "-d ainda diferente da prod — faltam
botão de estatísticas, 'Last day', e os erros do F12 não existem na
prod". Dica dele fechou o caso: a diferença NÃO era banco seed (1 vs 15
afiliados) nem idioma (EN dev vs PT hml = dados), era o TEMA inteiro.

**Causa raiz**: padrão `vendor/` solto na `GLOBAL_IGNORES` casa o
segmento em QUALQUER nível (semântica gitignore) — engoliu
`resources/views/vendor/filament-tables/` (override de blade Laravel
OFICIAL: o tema custom do painel, 4 arquivos trackeados). O painel dev
caía na toolbar default do Filament: sem dropdown de período
("Last day"), sem painel de indicadores, sem stats. Probe reproduziu:
sync não replica nada sob `resources/views/vendor/`. E os
ReferenceErrors do F12 que ele viu no dev (zero na prod) caíram junto —
pós-fix, página com **0 erros**.

**Resultado real**: commits `ba83621` + `9faf85c`. `GLOBAL_IGNORES` com
`/vendor/`, `/node_modules/`, `/storage/` ANCORADOS na raiz (dir gerado é
o da raiz; aninhado é código). Bug no caminho: `padrao_casa` fazia
`strip_suffix('/')` antes da âncora — `/vendor/` virava o segmento
literal `"/vendor"` e não filtrava NADA (apanhado pelo
`hash_da_arvore_ignora_globais_e_muda_com_conteudo`, que o pipeline com
grep engoliu e commitou vermelho — violação da regra "pipeline nunca
termina em grep"; consertado no commit seguinte com a suíte inteira sob
`pipefail`, 86 verdes). Sessão recriada, blades na VM, Playwright:
toolbar completa ("Last day" + toggle de tema), botão marrom
`rgb(104, 26, 9)` = tema aplicado, 0 erros. Nota: o `<link>` do tema
aponta pra URL que o vite dev serve como módulo JS (tag morta) — o CSS
chega pelo pipeline de módulos; inofensivo.

**O que NUNCA fazer**: pipeline de verificação terminando em `grep` sem
`pipefail` (engole exit code de teste falho e commita vermelho); confiar
que "não aparece na VM" = "não está no repo" — diff `git ls-files` vs
árvore da VM antes de culpar a sync.

## 18/10/2026 (parte 5) — live idempotente: fim do dev server duplicado e do hot órfão que apagava o CSS

**Intenção** (ok do Gabriel sobre a proposta do incidente): o dev server
do vite morreu silenciosamente no meio da tarde (SIGKILL sem rastro —
sem OOM no dmesg, container sem restart; dado não encontrado), o hot
file ficou órfão e o `/@vite` devolveu página failed em HTML — MIME
text/html derrubou CSS e Alpine de uma vez. E cada `flux up` re-disparava
`npm run dev` SEM dedup: segundo nascia de "Port in use" na 5174,
invisível ao roteamento.

**Resultado real**: commits `523e656` (feat) + `10a008e` (clippy). No up,
`decidir_live` (puro, testado) decide sobre DUAS fontes — hot file +
TCP connect na :5173 do container: ambas vivas = evento "live server já
ativo" e NADA é re-disparado; qualquer caída = remove hot órfão, mata
zumbis de vite (loop `/proc` sem depender de ps/pkill — o sh/npm do
wrapper sobrevive e completa o `rm -f public/hot` do contrato) e sobe de
novo. No router, hot órfão EM TEMPO REAL: path do vite com live_ativo
mas :5173 morta limpa o hot e cai pro FRANKENPHP (build) — página failed
num path de módulo nunca mais. 205 testes do fluxd verdes (1 novo),
clippy -D warnings limpo.

**Validado na VM com o ambiente real**: up duplo = UM dev server (3
listeners, sem 5174); kill -9 no vite → `/@vite/client` 404 do
frankenphp + home apontando `/build/` (site vivo com build); `flux up`
seguinte ressuscita (hot recriado, client 200 JS). Nota que o fallback
expôs: os assets do build de hoje carregam URL absoluta com IP de
container (`http://172.18.0.4/build/…`) — build gerado dentro do
container sem ASSET_URL correto; latente do modo build, não do fallback.

**O que NUNCA fazer**: confiar no wrapper sozinho para limpar hot —
com SIGKILL no sh o `rm` não roda; a limpeza precisa existir fora do
processo moribundo (up idempotente + fallback por request).

## 18/10/2026 (parte 6) — ASSET_URL injetado no override + zumbi-killer que funcionava errado

**Intenção** (pergunta do Gabriel): "não dá pra fazer igual o db, que
injeta no env os dados corretos?" — sobre o asset do build montado com o
IP interno do container (`http://172.18.0.4/build/…`).

**Causa** (fechada com dado, não suposição): o proxy reescreve o header
`Host` para o IP do container (`proxy.rs` forward) — no modo build o
Laravel monta asset E ROTAS pelo Host percebido. `ASSET_URL` nem existia
no `.env` (verificado). E o mecanismo do DB (`DB_HOST` no override,
vencendo o `.env`) era aplicável: a plataforma injeta infraestrutura, o
`.env` do projeto não manda.

**Resultado real**: commits `095551e` (override injeta `ASSET_URL` —
dev = host `-d`, prod = host raiz, mesmo mecanismo do `DB_HOST`) e `c148850` (pid correto no zumbi-killer). Dose de humildade: o
`matar_vite_zumbis` comitado de dia usava `kill "${p#/proc/}"` —
devolvia `"72/cmdline"` pro kill (EINVAL silencioso, nada morria);
apanhado validando ao vivo contra o live legítimo do próprio Gabriel
(pid 48/72, vivo desde o boot do container). Corrigido com
`basename(dirname())` + redeploy. O projeto precisou também do
`config/vite.php` (não existe no scaffold dele): sem o arquivo o Laravel
nem lê `ASSET_URL` — o flux injeta a env, o config do projeto a lê
(espelho exato de `config/database.php` + `DB_HOST`). Fim a fim
verificado: `env` e `config('vite.asset_url')` = `https://vippers-d.
bitello.xyz` no container; kill real do vite → `/@vite/client` 404 do
frankenphp + hot limpo → `flux up` ressuscita (client 200).

**E o "aberto" acima fechou no mesmo dia** (commit seguinte, deployado):
o lado Laravel já estava pronto — o vippers tem
`trustProxies(at: '*')` no `bootstrap/app.php` — faltava só o fluxd
injetar `X-Forwarded-Host` (host original) + `X-Forwarded-Proto: https`
no forward. Validado: zero `172.18` no HTML, `signin` =
`https://vippers-d.bitello.xyz/signin`. Com isso rotas, assets e Livewire
montam URL pública em QUALQUER modo (live ou build), sem patch por
projeto e sem depender de `ASSET_URL` — que segue de pé como cinto e
suspenders.

## 17/10/2026 (parte 2) — chaves mortas do flux.toml viram função: [domains], [db] rebuild_policy, [health] real, [branding]

**Intenção** (pedido do Gabriel): a auditoria desta sessão mostrou 9 seções do
exemplo TOML citando feature morta ou parcial; ele escolheu 4 para fechar
agora — as 4 viraram função de verdade, cada uma com teste.

**`[db] rebuild_policy` (05)**: `acao_dev(policy, mutadas, novas)` pura em
`fluxd/src/db.rs` decide o braço dev: `never` pula o pipeline com evento
contando as pendências (e diz como aplicar), `always` reconstrói em TODO dev
up mesmo com plano limpo, `auto` é o comportamento histórico. `DbSection::
rebuild_policy()` default `auto` — quem nunca declarou não muda nada.
`migrate_cmd` (node/rust) não é afetado pela policy.

**`[branding] logo_url` (15)**: `BrandingSection::logo_url()` (vazio = None);
`pages::html_page` renderiza `<img>` aplicado nas páginas de espera/falha,
URL escapada; `router.rs` resolve o logo do TOML gravado — parse falho não
derruba a página (só tira a marca). Páginas de plataforma (404, API) ficam
sem logo.

**`[health] path` (06 — F9 fechada)**: probe HTTP REAL em dois pontos.
(1) Gate da troca blue-green (`trocar_cor`): depois de RUNNING, espera o app
da cor nova responder `GET {health.path}` (30×1 s, timeout 2 s, direto no
IP:porta do container pela rede docker — mesmo cliente do proxy). Falha
ABORTA a troca antes do ponteiro se mover. (2) `/status`: container RUNNING
só merece `"awake"` com o path respondendo; senão `"waking"` — o `flux up`
continua esperando em vez de celebrar cedo. `docker::alvo_app` resolve o
alvo; `compose::saude_ok` é o probe unitável.

**`[domains]` (09 — state v4)**: `project_hosts(host, project, dev)` no
SQLite (SCHEMA_VERSION 3→4 com migrador v3; purge apaga a trilha). Registro
valida via `ProjectToml::hosts_custom(&domain)` — host TEM de estar dentro da
zona (o túnel cobre `*.{zone}`; fora dela o erro é explícito na borda), não
pode ser o painel, não pode começar com `vite-` nem o rótulo terminar com
`-d`; colisão entre projetos = 422 citando o dono; re-registro do dono
substitui. Routing: `ManagedHost::Custom { name, dev }` novo, batida EXATA
antes da derivação (`parse_custom` — `parse` puro continua derivado-only,
testes antigos intactos); `decision::decide`, `beat`, `host_env` e
`DockerSource`/`SqliteSource` (`HostSource::host_custom` com default `None`)
respeitam o ambiente do registro. Exibição (register/list/status/panel)
mostra o override com fallback na derivação. Hosts derivados CONTINUAM
routeando — `[domains]` ADICIONA, nunca remove; robots/sitemap seguem na
derivação (sempre válida). Branch de worktree NÃO se aplica a host custom.

**Verificação**: `cargo clippy --workspace --all-targets -- -D warnings`
limpo; `cargo test --workspace` = 336 passed, 0 failed (testes novos:
`acao_dev_segue_a_policy`, logo aplicado/escapado, `hosts_custom_valida_…`,
`host_custom_vence_a_derivacao_…`, `host_custom_do_domains_resolve_…`,
`hosts_custom_grava_resolve_e_purga`, `register_com_domains_persiste_…`).
PENDENTE de smoke na VM real: migrador v3→v4 do fluxd vivo, probe de health
contra container de verdade, registro com `[domains]` + túnel roteando host
custom (DNS `*.{zone}` já cobre).

**Docs**: `configuration.md` (4 linhas de tabela viraram verdade + changelog),
`deploy.md` (health gate antes da troca), `status.md` (R7/R12 + entregas).

**O que NUNCA fazer aqui**: host custom fora da zona (falharia silencioso no
Cloudflare); RUNNING valendo "awake" (já mentiu uma vez); logo em página de
plataforma; host custom com branch de worktree.

## 17/10/2026 — `[sync] use_dockerignore`: opt-in do `.dockerignore` nos ignores da sessão

**Intenção** (pedido do Gabriel): toggle no `flux.toml` para o sync respeitar
o `.dockerignore`, com chave para dizer onde o arquivo está. Auditoria prévia
desta sessão mostrou que a sync lia só `GLOBAL_IGNORES` + `extra_ignore` —
zero menção a `.dockerignore` no código.

**O que entrou**:

- `crates/flux-common/src/config.rs`: `[sync] use_dockerignore` (default
  **false** — nada muda sem decisão explícita) e `[sync] dockerignore_path`
  (default `.dockerignore`, relativo à raiz do projeto), com acessores e
  testes de parse/default.
- `crates/flux-cli/src/sync.rs`: `ignores_do_projeto(dir, sync)` — junta
  `extra_ignore` + padrões do `.dockerignore` (comentários `#` e linhas
  vazias fora, dedup, append-only: nunca re-inclui globais). Toggle ligado e
  arquivo ausente = ERRO com caminho na mensagem. `SyncSpec::for_project`
  integra — então sync start, watch, status/pause/resume/reset e os dois
  pontos de estabilidade (`flux up` em `main.rs`, `flux build`) herdam.
- Testes novos: 4 unitários do helper + 1 de integração do `for_project`
  (globais na frente intocados). Gate local: `cargo clippy --workspace
  --all-targets -- -D warnings` verde, `cargo test --workspace` = 329 passed,
  0 failed.

**Limitação declarada** (doc, não silêncio): os padrões passam VERBATIM ao
mutagen e ao `caminho_ignorado` da plataforma — a semântica exata do
dockerignore (last-match-wins, precedência das exceções `!`) NÃO é
reproduzida. Subconjunto suportado = padrões simples de caminho/glob.

**Docs**: `docs/sync.md` (seção "The `.dockerignore` opt-in"),
`docs/configuration.md` (exemplo + 2 linhas de tabela + changelog),
`docs/STATUS.md` (R5 atualizada + entrega desta sessão), `flux.toml.example`
(seção `[sync]` documentada; teste de parse da raiz verde).

**O que NUNCA fazer aqui**: ler o `.dockerignore` por default (quem nunca
declarou a chave não pode ter o sync mudado); traduzir semântica do Docker
para mutagen em silêncio; deixar arquivo ausente virar fallback calado.

## 14/10/2026 (parte 11) — F2 FECHADA NO USO DIÁRIO: sync/watch/build no CLI, hub de sync no fluxd, card Sync no painel

**Intenção** (pedido do Gabriel): fechar a fase 02 de ponta a ponta — CLI
conversando com o fluxd sobre o estado do mutagen, build de assets com janela
de silêncio, `flux watch` como ponte e o painel mostrando e acionando o sync.
Workflow de 4 frentes paralelas (CLI, fluxd, painel, docs) sobre a árvore
compartilhada + revisão independente com 317 testes. Gate final
`cargo test --workspace` ficou para o orquestrador — NÃO rodei nesta entrada.

**CLI** (commit `89886e0`):

- `flux sync status/pause/resume/reset` ligados ao mutagen real: `status`
  imprime rótulo/pausada/arquivos/pendências alpha-beta/conflitos/last_error
  e `ok · sem pendências` quando `saudavel()`; `reset` = terminate+create
  com poll de status a cada 2 s até ociosa (teto 600 s, erro gritado).
- `flux build` NOVO, em 4 passos (substitui o `Cmd::Build` antigo que batia
  em rota inexistente do fluxd → 501): [1/4] contexto + `sync::create`
  idempotente; [2/4] janela de silêncio da árvore por DUPLA leitura de hash
  (sha256 de caminho+tamanho+mtime, sem ler conteúdo e sem crate de inotify;
  teto de 3 rodadas); [3/4] lease + SSH DIRETO `flock /srv/flux/build.lock
  docker exec <ctr> sh -lc 'cd /var/www && cmd'` com teto próprio de 1800 s
  — direto porque o endpoint de exec do fluxd corta em 120 s server-side
  (`fluxd/src/ciclo.rs:461-463`); [4/4] exit real (124 no teto, estilo GNU
  timeout). Default de comando: só laravel (`npm run build`).
- `flux watch` novo: loop de 5 s, `POST /sync/report` por sessão `flux-*` e
  `GET /sync/status`; consome a fila de rescan reconstruindo a spec da
  sessão viva + `sync::reset` + re-report com `rescan_applied=true`; erro
  sempre logado com origem; contra fluxd morto o ciclo degrada a ~11 s sem
  perder tick (medição instrumentada, revertida depois).
- Chaves novas em `flux-common/src/config.rs`: `[db].silence_window_secs`
  (default 5), `[build] {command, service, silence_window_secs}` (default
  180, `deny_unknown_fields`); `flux.toml.example` na raiz com teste que
  descomenta e parseia o arquivo contra o struct.

**fluxd** (commit `66a22e5`): `crates/fluxd/src/sync.rs` novo — upsert de
relatos em SQLite (tabela `sync_status`, SCHEMA_VERSION 2→3 com migrador v2
e v1), `POST /sync/report` (204), `POST /sync/rescan` (202; 404 com causa),
`GET /sync/status` — as três atrás do gate Bearer existente (401 testado);
eventos scope `sync` em rescan pedido/aplicado; `purge_project` apaga a
trilha de sync do projeto.

**Painel** (commit `66a22e5`): card Sync no DASHBOARD de cada projeto —
badge colorido (saudável verde / pausada azul / trabalhando amarela / atenção
laranja quando há erro ou pendências, sobrepõe as outras / sem sessão cinza),
arquivos, pendências, updated_at relativo, último erro e badge "rescan
pendente" — mais botão Rescan (`POST /projects/{name}/rescan` → flag no
SQLite consumida pelo `flux watch`; post/redirect/get com aviso "rescan
queued", erro real renderizado).

**Docs**: árvore nova em inglês em `docs/` (13 arquivos) + legado movido
para `doc-old/` (22 renames) — vão no commit deste diário.

**Achado "critical" da revisão NÃO reproduz**: o revisor apontou que a
reconstrução do rescan assumiria `user@host` num campo que o mutagen não
serializa. Na árvore final `endpoint_de` RECOMBINA os campos separados
`user`+`host` (`crates/flux-cli/src/sync.rs:602-608`) e `spec_da_sessao`
separa de novo em '@' com erro explícito quando não fecha
(`crates/flux-cli/src/main.rs:1943`), com teste provando a recombinação
(`sync.rs:925`). Registro para não re-abrir como bug.

**Verificação**: revisor rodou `cargo test -p flux-common -p flux-cli -p
fluxd` = **317 passed, 0 failed**; contrato JSON CLI↔fluxd conferido campo a
campo. Smokes read-only do CLI: `flux sync status` sem flux.toml erra com
"sessão `flux-Flux` não existe" (exit 1); `flux watch` contra fluxd morto
descobriu as sessões vivas reais e seguiu de pé. Caminhos mutadores (`flux
build`, `flux sync reset`, round-trip do Rescan no painel) cobertos por
unit/wiring — ainda sem testemunha ao vivo na VM.

**O que testar**: (1) `flux sync status` e `flux sync reset` num projeto com
sessão real; (2) `flux build` no vipa (assets buildados dentro do container,
exit 0, lock global segurando build paralelo); (3) painel: card Sync verde +
botão Rescan → aviso "rescan queued" → flag consumida pelo watch; (4) aceite
1 da 02 com 10 amostras (arquivo salvo no Windows → visível na VM em < 5 s).

## 14/10/2026 (parte 10) — F4 fechada (rota de deploy + token por projeto) e runner self-hosted buildado na VM

**Intenção** (pedido do Gabriel): rodar o plano orquestrado de runners —
fechar a F4 do fluxd (rota pública de deploy + token por projeto) e colocar a
infra do runner self-hosted de pé: repo próprio, snapshot da VM e imagem
buildada. Escopo do runner foi REDEFINIDO na rodada: em vez da imagem mínima
da F0 do plano, runner estilo tuxon com imagem quente completa (PHP 8.2–8.5,
Node 22/24, gcloud, lastpass-cli) no repo `gabrielbitello/flux-runner`.

**F4 — rota de deploy pública** (2 unidades em paralelo no working tree
compartilhado, nada commitado):

- Unidade a (`deploy.rs`, `router.rs`, `decision.rs`, `lib.rs`,
  `config.rs`): `POST /api/projects/{name}/deploy` nestada SÓ no host do
  painel no router :8080 (teste prova rotas de controle da :7420 inalcançáveis
  pela rota pública), atrás da flag `[deploy].public_route` — default FALSE
  (fechada); flag desligada = rota some em 404 brandiado (rollback = desligar
  flag, testado nos dois caminhos). Handler com ordem de fechamento: método
  ≠ POST → 404 fantasma; rate limit PRÓPRIO por projeto ANTES do auth
  (bucket dedicado 10/min burst 10 — 429 + Retry-After do 11º em rajada;
  borda R30 intocada); auth fail-closed contra `deploy_token_hash` (sem
  Bearer 401 + evento, sem cadastro 503 com comando, token de OUTRO projeto
  403 com causa, leitura falha 503); corpo estrito `{ref,actor?,run?}` com
  `ref` = SHA 40 hex (senão 422); 409 para deploy concorrente (guard em
  memória, solto pelo pipeline em qualquer desfecho); 202 + `tokio::spawn`
  com rastro obrigatório em `deploy_log` + `events` — nada silencioso.
  Pipeline declarado como CENÁRIO B: prepara o release-dir imutável
  `/srv/flux/releases/{name}/{sha}` (`git fetch origin` + guard
  `merge-base --is-ancestor` recusando SHA órfão + `git worktree add
  --detach`), mas build `{name}-prod:{sha}` e subida de container NÃO sobem
  (subida coerente é a blue-green da F10 — subir hoje herdaria
  `restart: "no"` de dev). `api.rs` ganhou APENAS `pub(crate)` em
  `bearer_token`/`sha256_hex`/`hash_confere`; `lib.rs:66` atualizado
  documentando a rota como ÚNICA exceção pública.
- Unidade b (`state.rs`, `flux-cli/main.rs`): SCHEMA_VERSION 1→2 com tabela
  `deploy_tokens`, migrador v1→v2 preservando dados com o guard de adulteração
  intacto; `set_deploy_token_hash`/`deploy_token_hash` fail-closed;
  `flux project token <nome>` real no lugar do stub — token CSPRNG, sha256
  lowercase 64 hex gravado via ssh sqlite3, nome validado contra
  `[a-z0-9-]` antes do ssh, falha de ssh com stderr real e exit ≠ 0, token
  claro impresso UMA vez, regenerar revoga (INSERT OR REPLACE).

**Testes e portões**: 5 cenários novos em 2 arquivos de teste (auth
fail-closed via router HTTP real; rate limit com 11 requests reais → 429 do
11º com Retry-After; 409 concorrente determinístico em runtime
current-thread, estável em 5 execuções; SHA órfão recusado com git real em
tempdir + release imutável; migration v1→v2 em banco real preservando dado,
com adulteração recusada nos dois caminhos do guard). Comando e resultado:
`cargo test -p fluxd` → **195 passed, 0 failed** (178 unit + 4
deploy_integration + 8 integration + 1 schema + 1 sleep + 2
state_migration_integration). Portões: `cargo fmt` + `clippy -D warnings` +
test (fluxd, flux-cli) verdes; sem dependência nova. Restou 1 warning
herdado em `state.rs:527` (arquivo da unidade b), fora dos meus arquivos.

**Runner self-hosted**:

- Repo `github.com/gabrielbitello/flux-runner` publicado PRIVADO (Makefile,
  `image/`, `deploy/`; `deploy/.env` AUSENTE confirmado — só placeholder).
- Snapshot VirtualBox `pre-flux-runner-build` criado ANTES de mutar a VM.
- Preflight na VM Flux: `/dev/sda1` com 61G livres (limite 8G), Docker
  29.9.0. Repo copiado por tar-over-ssh.
- Tentativa 1 FALHOU no passo gcloud: `E: Package google-cloud-sdk has no
  installation candidate ... However the following packages replace it:
  google-cloud-cli` (pacote renomeado upstream). Fix mínimo no HOST em
  `image/Dockerfile:148` (`google-cloud-sdk` → `google-cloud-cli`, 1 linha,
  NÃO commitado — decisão de commit fica com o Gabriel) e recopiado via scp.
- Tentativa 2 verde com cache: `google-cloud-cli` 589.0.0-0 instalado,
  `lastpass-cli` compilado em `/usr/local/bin/lpass`, zero ERROR no log,
  `make` encerrado limpo. **Imagem `flux-runner:candidate` presente na VM:
  4582 MB** (`docker image inspect` = 4805455756 bytes, bate com
  `make size`). O aviso `AVISO: flux-runner:current ausente no cache local`
  do `make size` é esperado — promote é proibido nesta execução, tag
  `current` não existe.
- Cerca respeitada: nada de `systemctl`, compose, prune ou container tocado
  na VM que serve prod. Tempo total ~12 min (2 tentativas de ~6 min) contra
  janela de 75 min.

**Pendente** (nesta ordem): colar PAT real no `deploy/.env` (runner NÃO
subiu); `make up` (unit systemd) + job de teste executado 5x seguidas; E2E
F5 (comutar pool → push → 202 pela cadeia pública → release na VM). Lacunas
R10 registradas no STATUS: blue-green/drain/lock, perfil estático completo,
rollback comandado, rotação de releases (spec 10:48).

## 14/10/2026 (parte 9) — WORKFLOW DE 7 FRENTES: ciclo CLI, beat, WAF, observe 24h, live+seed

**Intenção** (pedido do Gabriel): fechar o ciclo de uso diário (1: down/logs/exec),
beat JS (2), Adminer (3), SQLi/path scan com 403 e LAN fora do bloqueio,
monitoramento de recursos 24 h MUITO detalhado com filtros + perícia de pico
("gravar o que a imagem e as irmãs faziam no pico"), live server no dev
configurável (prod é só build), migrate automático com seed controlável.
"/workflow com o máximo de agentes assíncronos possíveis".

**Execução**: dwfrun-5788c36a — 7 construtores com arquivos disjuntos (stubs
pré-declarados em lib.rs para ninguém tocar arquivo alheio) + integrador +
portões determinísticos (fmt/clippy/test, 3 rodadas) + revisão de olhos
frescos com confirmador por achado. 2 escaladas resolvidas ao vivo: fallback
da seed = TRUE (spec 05 > frase mal escrita do meu prompt); pagina-observe
entrega com verde do próprio escopo (falhas remanescentes eram da frente
observe, ainda rodando). **242 testes no workspace**; commits `caa6c08`,
`c73929b`.

**Entregas** (todas provadas AO VIVO pós-run):
- `flux down/logs/exec` reais (lease segurando acordado; SSE `data:` por
  linha; exec com exit real — truncado = -1, não falso 0; 409 honesto quando
  o projeto dorme).
- Beat JS: `/__flux/beat` 204 + script injetado em HTML elegível (prova:
  grep no HTML pelo domínio público).
- WAF ENFORCE (decisão do Gabriel, acima do shadow da 16): SQLi + path scan
  → 403; LAN (192.168.140.0/24 + loopback) nunca bloqueada. **Furo achado na
  prova e consertado**: internet via túnel chegava com IP do cloudflared e
  herdava a allowlist — precedência agora é CF-Connecting-IP > XFF >
  ConnectInfo. Prova final: internet 403, LAN 200, /.env 403.
- Observe: sampler 30 s → metrics_1min (retenção 24 h), perícia de pico
  (cpu>80% ou mem>85% do limite) com snapshot JSON da imagem + irmãos
  coletados na hora, anti-spam 300 s; página `/observe` no painel (SVG 24 h,
  filtros geral→projeto→container, peaks expansíveis).
- Live server: `[dev] live` no flux.toml → exec -d no acordar (evento;
  nunca derruba o up) — provado com comando marcador.
- Seed: `[db].seed_on_rebuild` + `flux up --seed/--no-seed`; precedência
  CLI > toml > default da spec (true); NUNCA em prod.

**Adminer (3 do pedido)**: NÃO entregue ainda — ficou de fora do workflow
(sem frente atribuída); pendência honesta.

**Achados da revisão não corrigidos (baixos, registrados)**: peaks sem poda
(576 linhas/dia teórico em pico contínuo); exec com saída >256 KB pode
reportar exit de execução parcial; WAF depende do Caddy setar XFF (sem XFF
parseável = fail para ConnectInfo = loopback); LIKE do filtro ?projeto não
escapa %/_ (superfície autenticada).

**Próximo**: Adminer (F12), watch dos teardowns 6 h, SSE de logs no painel,
F10 (cotas) quando o 3º projeto entrar.

## 14/10/2026 (parte 8) — PRIMEIROS PROJETOS REAIS: presente-digital e djm VIVOS

**Intenção** (pedido do Gabriel): dev-only de presente-digital e djm ("sigla
djm"); `flux up -m` como wizard que GERA o `flux.toml`; prod continua comando
separado (99% é dev); modo dev temporário que se apaga da VM após 6 h sem
interação — nunca nada fora da VM.

**Entregas de código** (commits `2f0d9c2`→`24ccd32`): specs 06 (wizard) e 14
(temporário); `[temporary]` no flux-common; `temporary.rs` no fluxd (sweep de
60 s, relógio = interação→created_at, teardown compose down -v → rm dirs →
purge SQLite POR ÚLTIMO, nome inseguro = recusado); wizard `-m` no CLI
(auto-detecta framework, recusa flux.toml existente); **ciclo completo do
`flux up`** — sync mutagen idempotente → `POST /projects/{name}/up` (202 +
background: guard re-varre, override com `ports: !reset`/flux-net/`DB_HOST=
flux-db` gerado dos services REAIS do engine, `compose up -d --build`) →
poll do estado do ENGINE (não da linha de sono — falso positivo do default
'awake' provado no DJM) → migrations.

**Infra**: flux-db (mariadb:11) healthy em `flux-net`; DBs `{name}` +
`{name}_test` com users por projeto; regra NAT órfã `healthz` 7420 deletada.

**Projetos**: composes adaptados nos 2 repos (presente-digital `a0bbf05`,
djm `0b6a6ff`) — service `app`, mysql/phpmyadmin/tunnel/docker.sock FORA
(banco único, tunnel ÚNICO no host — o cloudflared do container do djm
brigaria pelo ingress). `.env` exclusivo da VM (sync ignora, persiste);
vendor/node_modules/storage das massas: composer/npm/migrate RODADOS no
container (sync não carrega artefatos).

**Resultado**: `https://presente-digital-d.bitello.xyz` → **200 em 254 ms**
(landing completa); `https://djm-d.bitello.xyz` → **302 → /entrar → 200**
(6 containers: app/worker/reverb/scheduler/stream/pi; rádio fica no profile
`radio` com credencial Spotify preservada). Robots dev `Disallow` (R22) nos
dois. Painel mostra os 2 projetos com auth.

**Tropeços reais** (registrados como NUNCA): (1) include do compose resolve
caminho pelo CWD — `./serve` do include não é do arquivo incluído; o fluxd
agora passa `-f` do compose real (`escolher_compose`); (2) `trim()` dentro
de `filter` não propaga pro `all()` — stub só-include era escolhido; (3)
pipeline de verificação terminando em pipe engoliu clippy/teste FALHANDO e
commitou quebrado 2× — verificação com exit code visível daqui em diante;
(4) `env_file` do mariadb quer `MARIADB_ROOT_PASSWORD`, não `DB_ROOT_PASSWORD`.

**O que NUNCA fazer** (novo): nunca confiar no `mode` da linha de sono como
estado de container (nasce 'awake'); nunca rodar `flux up` esperando build
síncrono no request HTTP (202 + poll); nunca marcar projeto real como
temporário sem o Gabriel saber — os DOIS entraram temporários (6 h) por
pedido dele: sem interação 6 h, a VM apaga sync+containers (repo Windows
intocado; `flux up` recria tudo).

**Próximo**: assistir os primeiros teardowns de 6 h (validação real do 14);
`flux sync reset`/`logs`/`exec` polidos; F12 Adminer; SSE de logs no painel.

## 14/10/2026 (parte 7) — F7: Caddy TLS + auth do painel + mutagen REAL

**Intenção**: fechar a cadeia de tráfego da 03 dentro da VM (Caddy → fluxd),
destravar o painel para o wildcard público com auth real (o NUNCA da 03/08) e
provar a sync mutagen com binário de verdade (F2).

**Auth real do painel (F8 núcleo, commit `74c8c1e`)**: `panel_auth.rs` —
Argon2id puro-Rust contra `/srv/flux/secrets/panel.argon2` (re-lido a cada
login; ausente = 503 honesto com a instrução de geração, fail-closed), sessão
por cookie `HttpOnly; SameSite=Lax` de 12 h em memória, rate limit 5 logins/min
por IP (antes de tocar no hash), guard em toda rota exceto `/login`. O painel
ENTROU no router público via `Action::Panel` (host `flux.bitello.xyz`) — o
cerco da porta 7421 virou atalho de debug, agora em `127.0.0.1`. Os três
binds do fluxd colaram no critério da 09 (só 22/80/443 respondem de fora).
78 testes no crate; e2e provado pelo TLS: sem sessão → 303 `/login`,
`/login` renderiza, login sem hash → 503 com instrução.

**Caddy estático (03)**: Caddyfile catch-all `*.bitello.xyz` → `tls internal`
→ `127.0.0.1:8080`. Achado real: bloco `:443` nu morria com
`tlsv1 alert internal error` (sem SNI não há cert pré-emitido) — corrigido com
`default_sni *.bitello.xyz` global, spec 03 atualizada. Prova do HOST via TLS
(host-only): proxy 200 nginx em 64 ms, ghost → 404 brandiado, painel → 303,
robots dev → `Disallow: /`.

**Mutagen real (F2 fechado na mecânica)**: `mutagen.exe` 0.18.1 +
`mutagen-agents.tar.gz` (bundle é arquivo SEPARADO no zip — sem ele o agente
não instala na VM) em `%USERPROFILE%\.flux\bin\`. Sessão real one-way-replica
Windows→VM: arquivo apareceu no `/srv/flux/projects/` em **374 ms** (aceite da
02: < 5 s). `~/.ssh/config` ganhou entrada `192.168.140.2` com a chave do Flux
(`IdentitiesOnly yes` — a chave nunca vai para outra máquina, 09).
`mutagen_bin()` do CLI resolve `MUTAGEN_BIN` → `%USERPROFILE%\.flux\bin\` → PATH.

**cloudflared no host (FECHADO à noite)**: binário 2026.10.0, serviço Windows
Running. Três tropeços registrados: (1) `.ps1` UTF-8 sem BOM — PS 5.1 lê como
ANSI e em-dash vira aspa curva (0x94) quebrando strings no parse → scripts
do repo saem ASCII-only; (2) chave de EventLog órfã da era devfactory fazia o
`service install` rolar back em silencio (serviço "installed", nada no SCM) →
script remove a chave e faz throw em exit ≠ 0; (3) o aviso do dashboard que
quase passa batido: **hostname curinga `*` não cria registro DNS** — o CNAME
`*` antigo apontava pro tunnel velho (1033 na internet); apontado à mão pro
tunnel novo. Prova final pela internet: `zzz.bitello.xyz` → 404 brandiado em
99 ms, `flux.bitello.xyz` → 303 guard, login renderiza, robots `Disallow`,
TLS real válido sem `-k`. **F7 FECHADO.**

**Higiene**: `passwd -d flux` — senha temporária do serial removida
(`passwd -S` = NP); SSH sem chave = `Permission denied (publickey)`.

**O que NUNCA fazer** (novo desta fase): nunca montar painel sem o guard de
sessão; nunca apontar o tunnel direto a container (sempre Caddy → fluxd); nunca
deletar `mutagen-agents.tar.gz` do diretório de binários; nunca confiar no
"installed" do cloudflared sem checar o SCM (`Get-Service`).

**Próximo**: primeiro projeto real com `flux up` + sync (página de espera
pela internet); hash da senha do painel (`printf '%s' 'SUA-SENHA' | argon2
"$(openssl rand -hex 16)" -id -e > /srv/flux/secrets/panel.argon2` dentro da
VM); F13 porteiro central (`fluxhost :8443`) na frente do cloudflared.

**CLI no PATH com túnel automático (ainda 14/10, commit `e5203a3`)**:
`flux.exe` release em `%USERPROFILE%\.flux\bin` (dir no PATH de usuário —
mesmo lugar de mutagen/cloudflared). `tunel.rs`: a `:7420` é 127.0.0.1-only
na VM (09), então o CLI sobe `ssh -N -L` SOB DEMANDA — probe TCP, processo
desapegado com CREATE_NO_WINDOW, idempotente. Dois achados reais: (1) SEM
`-f` — o OpenSSH do Windows (System32) não faz fork como o do Git Bash;
(2) regra NAT órfã `healthz` (host 7420 → VM 7420) da sessão anterior fazia
o probe ver porta "aberta" e o request morrer no NAT (fluxd não escuta na
interface) — deletada via `controlvm natpf1 delete`. Config global criado em
`%USERPROFILE%\.flux\config.toml` (token dev). Provado dos dois mundos:
PowerShell (ssh.exe System32) e Git Bash (MSYS ssh) → `flux status`
atravessa o túnel e responde honesto ("projeto não registrado — rode flux
up; registrados: teste").

## 13/10/2026 (parte 6) — FLUXD OPERACIONAL NA VM: router ponta a ponta provado

**Intenção**: pós-reboot do host (HVCI off + WSL/Docker desinstalados), subir a
plataforma de verdade.

**O que a investigação provou** (workflow dwfrun-b92ae519, 3 investigadores
read-only, 26 achados): a stack de rede do VirtualBox estava MEIO-INSTALADA —
driver `VBoxNetLwf` dava "erro interno" 5× e o serviço sumiu; host-only attach
falhava com `VERR_INTNET_FLT_IF_NOT_FOUND`; adapters recriados 3× no dia
(renumeraram para "Ethernet 5"); Flux.vbox divergiu (NIC1 virou e1000 sem
driver no guest, NIC2 NATNetwork). **Resquícios devfactory descartados como
causa** (caddy/coredns/cloudflared não estão no caminho host↔VM) — e foram
REMOVIDOS a pedido do Gabriel (serviço Cloudflared deletado, processos
mortos, tarefas desregistradas, pool UDP revertido, CrossDeviceService sob
demanda, 4 arquivos da sessão fdcd6fea apagados).

**Correção aplicada** (em ordem): `netcfg` registrou `oracle_VBoxNetLwf`
(rodando, bound na host-only), `pnputil` + `netcfg` registraram
`oracle_VBoxNetAdp6`, host-only recriada ("adapter #4", 192.168.140.1/24),
NICs da VM reescritas (virtio NAT + pf 2222/7420; virtio host-only).

**Resultado — plataforma viva**:

- SSH DIRETO `flux@192.168.140.2` em ~20 s pós-boot (nativamente; snail morto
  confirmado).
- `fluxd` compilado DENTRO da VM (rustup 1.99, build-essential, 6 vCPUs) com
  TODAS as fases: F2 sync, F3 router/docker, F4 sono, F5 guard/migrations,
  F6 API+CLI, F8 painel, R30 borda.
- Instalado via systemd (`scripts/host/install-fluxd.sh`, corrigido para criar
  config mínima idempotente): `fluxd.service` active, healthz
  `{"status":"ok","version":"0.1.0"}`.
- **Router ponta a ponta provado com container real** (nginx:alpine com labels
  da convenção): proxy 200 + `x-robots-tag: noindex` (dev), container parado →
  página de espera 200, host fantasma → 404 brandiado, `/robots.txt` →
  `Disallow: /` (R22).

**Estado**: fluxd-linux no E: OBSOLETO (compilação agora é dentro da VM).
`flux.toml` token da API: settings `api_token_hash` no SQLite (sha256), setado
na VM. Pending list honesta: Caddy reverso + tunnel (F7), worker de build no
CI para não depender de rustup na VM, painel na 7421 sem auth (F8 real antes
de expor).

**Próximo**: Caddy na VM servindo `*.bitello.xyz` → fluxd (F7), primeiro
projeto real sincronizado (F2 com mutagen binário), painel com auth.

## 13/10/2026 (parte 5) — F2, F6, F8 e borda R30 por workflow assíncrono (6 agentes)

**Intenção**: "implemente mais 4 fases de forma assíncrona usando /workflow com o
máximo de agentes possível, foco operacional" — com proibição dura de tocar
WSL/Docker/Ubuntu (outras coisas usando; desinstalação é decisão do Gabriel pós-
reboot). Fases escolhidas por serem 100% código e testarem SEM engine: F2, F6,
F8, R30.

**Como rodou**: workflow `dwfrun-aa90c392` — 4 construtores paralelos com
ARQUIVOS DISJUNTOS (nada de conflito), integrador que liga os módulos e caça
compile, portões determinísticos (`cargo clippy -D warnings` + `cargo test
--workspace`, 3 rodadas de correção), revisor de olhos frescos no diff, correção
dos achados, portões de novo. 3 escaladas resolvidas ao vivo (ligação de deps do
workspace nos Cargo.toml, ponte de testes #[path] do sync, 1 linha de `pub mod
edge;` no lib.rs).

**Entregado** (commits `e959857`, `9ab1b0b`, `24b9775`, `795459e`, `d6c4412`):

- **F2** — `crates/flux-cli/src/sync.rs`: orquestração mutagen completa
  (one-way-replica, 10 ignores globais da spec 02, sessão por projeto +
  worktree slug, status via JSON Lines do template nativo, create idempotente
  com aviso de reuso, reset = terminate+create com full rescan). 23 testes.
- **F6** — `crates/fluxd/src/api.rs` reescrito: register/status/lease/schema
  com validação estrita e auth da 09 (token sha256 fail-closed, 401 logado no
  events, sem hash configurado = 503 em tudo exceto /healthz; comparação
  constant-time); CLI real conversando com a API (ciclo dev com lease do sleep
  manager). 
- **F8** — `crates/fluxd/src/panel.rs`: dashboard/detalhe/eventos server-side,
  zero lib JS, curva 24h SVG, X-Robots-Tag, aviso de SEM AUTENTICAÇÃO visível
  (painel real com auth substitui antes de qualquer exposição).
- **R30** — `crates/fluxd/src/edge.rs`: borda tower montada NA FRENTE do
  router — 300 req/min burst 100 por host, 100 conexões, 413 cedo, 429/413
  família Flux vs JSON.
- **Integração**: edge na frente do router, painel na :7421 (porta própria por
  falta de auth), módulos declarados.

**Revisão independente**: 8 achados (1 high "borda não montada", 1 high
"primeiro create de sync quebraria", fallback da API sem gate, panel fora da
build, IPv6 no host_key, reuso silencioso de sessão, unwrap_or(0) do relógio,
comparação de token early-exit) — TODOS corrigidos pelo integrador antes dos
portões fecharem; conferidos um a um no código final por mim. Portões: clippy
`-D warnings` limpo + **127 testes** verdes.

**Estado**: sem WSL/Docker/VM tocados — testes de engine pulam por design.
`fluxd` Linux do E: NÃO inclui F2/F6/F8/R30 ainda — recompilar pós-reboot.

**Próximo**: pós-reboot → VM boot validado → recompilar `fluxd` Linux completo
→ instalar na VM → host-only → primeiro router ponta a ponta (acordar/dormir de
verdade + painel na 7421 + CLI `flux up` de um repo real).

## 13/10/2026 (parte 4) — F4 e F5: sono automático + guard/migrations, tudo provado em engine real

**Intenção**: "implemente os próximos 2" — as duas fases seguintes da ordem das
specs, ambas testáveis contra o docker do WSL enquanto a VM espera o reboot.

**F4 — sono automático** (commit `3212b52`):

- `sleep.rs`: sweep de 60 s ligado no `fluxd serve` (spawn tokio). Decisão
  PURA `should_sleep` (tabela testada): só dorme container `Awake`, ocioso
  além do limite, sem lease e sem cooldown.
- Sinais que zeram o timer: request proxyado (o router toca
  `touch_interaction`), lease de sessão (`set_lease` com TTL — canal do
  `flux logs -f` da F6), CPU acima do teto (snapshot de stats no sweep;
  `[sleep] cpu_percent_teto`).
- Cooldown anti-flapping de 5 min pós-acordar — `wake`/`ensure_awake`
  reportam se EXECUTARAM transição.
- Dev dorme com `stop` (`[sleep] idle_minutes`, default 15), prod hiberna
  com `pause`/`stop`/`off` (`prod_mode`, default pause 30 min) — direção da
  spec 11. `flux-db`/Adminer/`fluxd` nunca entram (sweep itera SÓ projetos).
- Verdade = Docker: sweep re-sincroniza `mode` divergente e grava evento.
- Teste gated em engine real: cooldown segura o recém-acordado; com sinal
  antigo + `idle_minutes = 0`, dorme (`stop`) e registra `sleeping_since`
  (12,5 s).

**F5 — guard + migrations** (commit `20ba7c4`):

- `guard.rs` PURO: varre compose (`image:`) e Dockerfile (`FROM`, multistage,
  `--platform`, `scratch` fora), pulando comentários. Match por BASENAME do
  repo — `bitnami/mariadb` cai em `mariadb`, `library/postgres` em `postgres`;
  coringas `mysql-*`/`postgresql*`; violação carrega arquivo + linha + imagem
  + padrão. Limitação honesta: varredura por linha (parse de YAML estruturado
  entra na F6, quando o fluxd já renderiza overrides). 8 testes.
- `[image_guard].block` default do config global agora é a lista COMPLETA da
  spec 05 (17 padrões).
- `db.rs`: `plan_migrations` diff por hash (novas/mutadas/apagadas) +
  `ensure_schema`:
  - laravel: novas → `php artisan migrate --force`; dev com mutação →
    `migrate:fresh` (+`--seed` conforme `[db] seed_on_rebuild`) + regravação
    do estado; **prod com mutação → ERRO e bloqueio SEM executar nada** (05).
  - node/rust: `[db] migrate_cmd` via `docker exec` a cada ciclo
    (idempotência é do comando); sem cmd → aviso explícito, nunca silêncio.
  - Execução SEMPRE dentro do container (`docker exec` — único shell da
    plataforma, 07). Hashes aplicados em `migration_state`.
- Teste gated: `migrate_cmd` roda dentro do container (marker criado no FS
  dele) e prod mutado bloqueia sem tocar no Docker.

**Estado**: 63 testes na suíte (20 commons + 38 fluxd lib + 5 integração) +
3 gated de engine. `fluxd` Linux recompilado com F4+F5:
`E:\flux\fluxd-linux` (11 MB). Faltam do F4/F5 para "SIM" no STATUS: janela
de silêncio do sync (F2), `flux-db` real, ciclo do `flux up` (F6).

**Próximo**: pós-reboot do host — VM boot validado → `fluxd` com F3+F4+F5
dentro da VM → host-only → router ponta a ponta. Depois F2 (sync mutagen) e
F6 (CLI real: `up/logs/exec/down` com lease de sono).

## 13/10/2026 (parte 3) — F3 adiantado: módulo Docker do fluxd com teste em engine real

**Intenção**: usar a janela em que o VM work está travado no reboot do host
(HVCI) para adiantar o F3 — o módulo Docker do `fluxd` — testando contra um
engine REAL (docker do WSL exposto em `tcp://127.0.0.1:2375`, temporário).

**Feito** (commits `c7947a2`, `f00a15c`):

- **`docker.rs` no fluxd** (bollard 0.21): `DockerSource` implementa o mesmo
  `HostSource` da decisão — estado do container via inspect (`Running`/`Paused`
  /`Starting`/`Sleeping`), alvo de proxy via IP na rede do compose + porta TCP
  exposta (default 80). Convenção de procura por LABELS (`com.docker.compose.
  project=flux-{name}-{env}` + service `app`), nunca por nome de container.
- **Ações**: `ensure_awake` (unpause/start antes do proxy — prod pausado
  invisível < 1 s, 11), `wake` (página de espera dispara em background, 03),
  `pause`/`unpause`/`sleep` (para o sleep manager F4).
- **Degrad honesto**: sem Docker (`FLUX_DOCKER_URL` ausente + socket ausente),
  router cai no `SqliteSource` com warn — o Windows de dev continua rodando a
  suíte inteira sem engine.
- **Teste gated com Docker real**: ciclo `Unknown→Starting→Awake→Paused→
  Awake→Sleeping` + alvo de proxy, validado contra o engine do WSL em 13 s.
  Roda sempre no CI que tiver engine; sem a env `FLUX_DOCKER_URL`, pula.
- **Pós-reboot pronto**: `scripts/host/install-fluxd.sh` (unit systemd
  `After=docker.service`, user `flux` + grupo `docker`, layout `/srv/flux` da
  spec 01) e seed v2 com `network-config` (hostonly `192.168.140.2` estático —
  nomes `enp0s3`/`enp0s8` A VALIDAR no primeiro boot). Binário `fluxd` Linux
  (bollard incluso, 9,1 MB release) já compilado e esperando em
  `E:\flux\fluxd-linux`.
- Trapaças aprendidas do bollard 0.21: options em `query_parameters` com
  builders (`ListContainersOptionsBuilder.filters(&HashMap)`), corpo de create
  é `models::ContainerCreateBody`, `start_container` sem turbofish, pull de
  imagem é stream (`futures_util`).

**FATO do WSL**: distro hiberna em segundos sem processo ativo — docker no
`tcp://2375` morre junto. Para testes longos, manter um `wsl sleep` vivo.
O tcp 2375 é DEV/TESTE temporário: pós-reboot o WSL nem sobe (toggle HVCI);
remover o override quando o fluxd passar a rodar dentro da VM.

## 13/10/2026 (parte 2) — Specs das decisões + VM VirtualBox provisionada até o limiar do host-only

**Intenção**: aplicar as decisões #1/#3/#5 nas specs, reescrever a 01 para o
hypervisor real, e provisionar a VM Debian de verdade no VirtualBox.

**Descoberta central (FATO)**: o host é **Windows 11 Home** — Hyper-V nem
existe nele (`Microsoft-Hyper-V-All` desconhecido). Spec 01 reescrita para
**VirtualBox 7.2.20** (GPL, checksum `a81777d2…` conferido). E o Windows tem
**Memória de Integridade (HVCI) ligada**, que mantém o hypervisor carregado e
empurra o VBox para o modo **NEM Snail** (lento/instável): primeira tentativa
com controlador SATA nem achava a raiz (genericcloud não tem driver AHCI —
`PARTUUID does not exist`), e com VirtIO a VM chegou a **desligar sozinha**.

**Feito**:

- Specs: [00](docs/specs/00-visao-geral.md) perguntas #1/#3/#5 RESOLVIDAS;
  [05](docs/specs/05-banco-unico-migrations.md) imagem `mariadb:11` + WSL sem
  nada a manter; [09](docs/specs/09-seguranca-config.md) migração do WSL
  cancelada; [01](docs/specs/01-vm-hyperv.md) reescrita para VirtualBox com
  equivalências `VBoxManage` e as duas lições duras (VirtIO SCSI, hypervisor
  off). Commit `a379390`.
- VM **Flux** criada e provisionada por cloud-init: EFI, 6 vCPUs, 4 GB fixos,
  VDI 80 GB (Debian 12 genericcloud pinado, SHA512 verificado), **VirtIO
  SCSI**, NIC NAT com pf `ssh→2222` e `healthz→7420`, seed NoCloud instalando
  Docker CE 29.9.0 + Caddy. Serial em `.flux\vms\serial.log`.
- cloud-init concluiu ("FLUX PROVISION COMPLETE after 84 s"), SSH respondeu,
  `fluxd` Linux compilado no WSL (rustc 1.99, 7,2 MB, release).
- Toggles do hypervisor aplicados e confirmados no log
  (`HVCI Enabled=0` + `bcdedit hypervisorlaunchtype off`) — **pendem o reboot
  do host** (decisão do Gabriel: ele reinicia quando quiser).
- Referência canônica dos passos + lições: [scripts/host/README.md](scripts/host/README.md).

**Pausado aguardando reboot do host** (aplicar nesta ordem):

1. `VBoxManage startvm Flux --type headless` → SSH `2222` → validar `docker
   version`, `caddy version`, `/var/log/flux-provision-done`.
2. `fluxd` da WSL para a VM (`scp -P 2222`), unit `fluxd.service`
   (After=docker.service), `curl 127.0.0.1:7420/healthz` via pf.
3. Host-only `192.168.140.1/24` + netplan estático `192.168.140.2` + SSH direto.
4. Netplan dentro do seed para os próximos provisionamentos.

**O que NUNCA fazer** (novas lições duras): provisionar genericcloud fora de
VirtIO; provisionar com o hypervisor do Windows carregado (NEM Snail); usar
`--natpf1`/`--nat-dnsproxy1` (sintaxe certa é `--nat-pf1`); `qemu-img resize`
em VDI (resize é do VBox).

## 13/10/2026 — Fundação de código: workspace Rust + núcleo do fluxd + CLI stub

**Intenção**: parar de escrever spec e começar a base de código que comporta
TUDO o que as specs pedem — R22/R23/R24/R30/R31/R32/R33 são todas camadas ou
variantes do MESMO pipeline de requisição do `fluxd`, então a fundação é esse
pipeline (dispatch por `Host` em máquina de estados) + o estado SQLite + os
schemas de configuração.

**Decisões do Gabriel nesta sessão** (fecham 3 das 5 perguntas da
[00-visao-geral](docs/specs/00-visao-geral.md)):

- **#1 banco único = MariaDB**, e **não precisa manter NADA do WSL** — a
  migração `flux migrate-from-wsl` (dump/import dos bancos do vippers) MORREU.
  O Flux nasce do zero; o WSL segue intacto até ele desligar na mão.
- **#3 Redis/valkey/memcached bloqueados por padrão** no guard de imagens —
  materializado no default de `[image_guard].block` do `flux-common`
  (`crates/flux-common/src/config.rs`).
- **#5 gerenciador de banco = Adminer** (LAN-only, linkado do painel, F12).
- Fundação de código (itens 1–4 da proposta) **aprovada e entregue**.

**Entregue** (commits `e9372a2`, `61a07ae`, `3939bb9`, sem push):

- **Workspace de 3 crates** (`crates/flux-common`, `crates/fluxd`,
  `crates/flux-cli`) + CI em `.github/workflows/ci.yml` (fmt + clippy
  `-D warnings` + test). Gates: 53 testes verdes, fmt limpo, clippy limpo.
- **flux-common**: `flux.toml` de projeto e config global com validação
  ESTRITA (`deny_unknown_fields` — chave desconhecida = erro, spec 06); todas
  as seções de fases futuras já declaradas (`[limits]`, `[queue]`, `[shield]`,
  `[status]`, `[tools]`, `[alerts]`…); `ManagedHost` com parse de
  `{name}`/`{name}-d`/`{branch}-{name}-d` por sufixo mais longo (hífen no nome
  do projeto coberto por teste); enum `framework`; `FluxError` com causa
  classificada (R33); tipos do protocolo CLI↔API.
- **fluxd núcleo**: SQLite WAL com o schema exato da spec 07 +
  `schema_version` em `settings` (recusa banco de fluxd mais novo — abre
  caminho para o upgrade com rollback da R25; corrompido → erro apontando
  `/srv/flux/backups/`, nunca recria silencioso); `decision.rs` PURA com o
  enum `Action` cobrindo a matriz completa da spec 03 (proxy / página de
  espera 200 / 503 JSON `service_waking` + `Retry-After` / "falhou" /
  404 brandiado / branch ausente / intercept de robots+sitemap R22-R23);
  páginas da família Flux (meta refresh 3 s, `no-store`, noindex em dev);
  proxy hyper STREAMING (hop-by-hop fora, sem buffering); falha de upstream
  vira página de estado — nunca 502 cru; `X-Robots-Tag: noindex` em TODA
  resposta de dev, inclusive proxy; API de controle :7420 bind 127.0.0.1 com
  `/healthz`, resto 501 com causa.
- **flux-cli**: árvore clap COMPLETA da tabela da spec 06 como stubs que
  recusam com fase de destino e exit 2 (a superfície de comandos é design de
  API). `flux db restore` já exige `--yes` antes de existir. `flux up
  homolog` → `ambiente inválido` (validação via `flux-common`).

**O que NUNCA fazer** (acumulado até aqui): ver lista da
[00-visao-geral](docs/specs/00-visao-geral.md) — segue tudo valendo.

**Limitações honestas da fundação** (não são bugs, são fases):

- proxy_target vem de `settings` (`proxy_target/{name}/{env}`) — resolução
  real de IP via bollard é F3.
- websocket upgrade e timeouts de borda (connect 5 s/health 90 s/idle 300 s)
  entram na F3; rate limit/WAF entram como tower layers na frente do
  `decision::decide` (R30/R32).
- token da API de controle nasce junto do primeiro endpoint real (F6).
- `branch_exists` responde sempre true até o `flux watch` existir (F11).
- Painel é placeholder — o real com auth é F8 (painel nunca fica público sem
  auth, spec 03).

**Como testar**: `cargo test --workspace` (53 testes, sem VM e sem Docker —
integração usa upstream dummy na loopback). Smoke do CLI:
`./target/debug/flux --version`, `./target/debug/flux up` (stub exit 2),
`./target/debug/flux db restore x y` (exige `--yes`).

**Próximo**: revisão do Gabriel nas edições propostas das specs (abaixo) →
F1 (`flux setup host` + VM Bookworm, PowerShell/cloud-init) e/ou F3
(resolução de IP via bollard + wake real + timeouts). Specs 00/05/09 ainda
descrevem o estado pré-decisão (#1/#3/#5) — edição proposta e aguardando ok,
não aplicada.

## 08–09/10/2026 — Specs v0 → v0.2

**Intenção**: definir a arquitetura completa do Flux antes de qualquer código —
gerenciador de containers Docker em VM Hyper-V Bookworm, CLI `flux` no Windows,
daemon `fluxd` na VM, porteiro como estudo de caso.

**Resultado**: 18 specs em `docs/specs/` (índice no [README](docs/specs/README.md))
+ template de CI em `docs/templates/deploy-workflow.yml`.

**v0.4 (10/10, quinta rodada — produto "site profissional")**: Gabriel escolheu
itens da lista de recursos de provedor; viraram R31–R34, fases F18–F20 e 3
specs novas.

- Spec 15 nova (R31): FORA de dev nunca página de erro padrão — família visual
  Flux (404 de host, 429, 413, "falhou", manutenção); erro gerado PELO APP
  passa intocado (página própria de prod vence por definição — quem gera o
  erro o desenha); em dev, erros crus. Modo manutenção: `flux maintenance
  on|off` → 503 + `Retry-After` (SEO correto), página com marca do cliente,
  bypass por URL com token 24 h, API recebe JSON, worker segue de pé,
  manutenção e deploy se bloqueiam mutuamente.
- Spec 16 nova (R32, decisão "segurança própria, sem terceiros"): security
  headers em TODA prod por padrão (HSTS, nosniff, Referrer-Policy,
  SAMEORIGIN, Permissions-Policy; server/X-Powered-By removidos); WAF próprio
  no router: padrões OWASP básicos (SQLi/XSS/traversal/cmd injection, corpo
  inspecionado só até 64 KB), paths sensíveis (`/.env`, `/wp-admin`…), bad
  bots por lista curada no repo, anti-brute-force (10 falhas/10 min → ban
  15 min), reputação de IP com pontos e decaimento (ban progressivo 1 h/24 h/
  7 d), tarpit opcional; **shadow mode 7 dias antes de enforce** — falso
  positivo nunca derruba cliente; `flux shield unban`.
- Spec 17 nova (R33): status público `flux.bitello.xyz/status/{name}` —
  navegador vê página (uptime 7/30 d, gráfico SVG do rollup 13, incidentes),
  API vê JSON; causa classificada: só o site caiu (fluxd sabe) / plataforma
  caiu (fluxhost serve status estático quando heartbeat quebra) / internet do
  servidor caiu (impossível ver por dentro — testemunha externa: 1 monitor
  gratuito no `healthz`, ou sonda no notebook; nunca usada para acordar nada).
- Backup (R34): banco de prod dumpado a cada 48 h, retenção 7 dias, `gzip -t`
  + alerta em falha (14). Backup de storage/uploads/VM: FORA por decisão dele.
- Em estudo / em dúvida (00 perguntas 6–7): cache de HTML na edge (Livewire +
  MP3 de rádio mudando quebram a premissa) e e-mail transacional (IP
  residencial não entrega no Gmail; relay free tier é terceiro).

**v0.3 (09/10, quarta rodada — maturidade operacional)**: Gabriel escolheu 13
itens da lista de lacunas; viraram R24–R30, fases F14–F17 e 2 specs novas.

- Spec 13 nova (R24): sampler de métricas no fluxd (rollup 1 min no SQLite,
  retenção 30 d), histórico no painel (SVG server-side, zero lib JS), alertas
  outbound (Telegram/Discord/e-mail com cooldown; gatilhos: crash loop, OOM,
  disco >80/>90%, tunnel down, deploy falho, flux-db/worker parado),
  dead-man's switch (fluxd bate no fluxhost a cada 60 s; 5 min sem = alerta
  PELO HOST), endpoint público `healthz` p/ monitor externo gratuito, logs com
  rotação (`json-file max-size 10m ×3`, journald 500 MB, `flux logs
  --since/--until`).
- Spec 14 nova (R25): snapshot pré-migrate de prod (`mysqldump
  --single-transaction` antes de TODO migrate de deploy com pendência,
  retenção 10, `flux db restore --yes`); DR `flux export/import` (secrets
  cifrados com passphrase na hora; tokens regenerados; meta ≤ 30 min sem
  dados / ≤ 60 min com); upgrade do fluxd (checkpoint Hyper-V, swap com
  rollback automático, containers não caem) e `flux self-update` (checksum,
  rename dance).
- Boot do host (01, R25): VM é a primeira coisa útil do PC — `vmms` + fluxhost
  Automatic + `AutomaticStartAction Start`; pós-boot prods voltam DE PÉ, devs
  dormindo; Windows Update/queda de luz cobertos; vCPUs da VM = metade do
  host (o PC continua utilizável).
- Host manda (11, R27): fila global de builds com `[queue] build_concurrency`
  default 1 e prioridade deploy prod > provision > build dev; dev builds com
  nice +10/ionice idle; provision on_wake entra na fila.
- Isolamento de rede (05, R28): `flux-{name}-net` por projeto + `flux-db-net`
  — container do projeto A não alcança banco do projeto B.
- Guard de runtime (05, R29): `privileged`, namespaces host, `cap_add`
  crítica, `devices`, docker.sock bloqueados (ou `--ack` com motivo gravado).
- Borda (07/03, R30): rate limit por host (300 req/min, burst 100, 429
  brandiado/JSON), teto 100 conexões, `max_body_bytes` 100 MB com 413 cedo.
- Multi-stack (06, R26): `framework = laravel|node|rust|static|custom` —
  Laravel com suporte máximo; node/rust via `[health] path` +
  `[db] migrate_cmd`; perfil de deploy por stack (10).

**v0.2.1 (09/10, terceira rodada)**:

- Pergunta 2 do sync FECHADA: **mutagen** ("usa o pronto" — decisão do
  Gabriel). Reescrever em Rust só se virar dor operacional real.
- R22 novo: homologação (`*-d.bitello.xyz`) invisível a bots — `robots.txt`
  gerado `Disallow: /` SEMPRE em dev (robots do projeto ignorado em dev) +
  header `X-Robots-Tag: noindex, nofollow, noarchive` em toda resposta de dev;
  painel `flux.` idem.
- R23 novo: `robots.txt` + `sitemap.xml` gerados automaticamente para prod
  QUANDO o release não traz `public/robots.txt`/`public/sitemap.xml`;
  preexistente vence, nunca sobrescrito. Detecção no deploy (flags
  `has_robots`/`has_sitemap` no SQLite), não por request.
- Crawler NUNCA acorda a VM em Saved: porteiro central (`fluxhost`) responde
  robots/sitemap localmente (12).
- Honesto: robots/noindex são honorários — bot malicioso ignora; esconder de
  verdade exigiria auth em dev (toggle futuro `[dev] basic_auth`, fora de
  escopo).

**v0.2 (09/10, segunda rodada de observações)**:

- FATO novo: bancos REAIS do vippers (`vippers`, `vippers_afiliados`,
  `vippers_test_fix_g1..g8`, `base-laravel`) moram no `mariadb` compartilhado
  (`mysql:8.4`) — conferido por `SHOW DATABASES`. Os `mysql:9.3` por-dev são
  sobras dokploy Exited, não alimentam nada. WSL segue INTACTO até migração
  assistida (`flux migrate-from-wsl`).
- Spec 12 nova: VM inteira dorme em **Save-VM** (Hyper-V) após 30 dias sem
  acesso REAL (heartbeat/crawler não contam); **porteiro central no host
  Windows** (cloudflared serviço + `fluxhost :8443`) acorda a VM e entrega a
  rota — Alpine descartada com trade-offs registrados (guest Hyper-V não liga
  guest; par nativo custa ~50 MB vs ~256 MB).
- Wake de API: prod pausado responde o request original em < 1 s; prod parado =
  `503` JSON + `Retry-After` (padrão HTTP, nunca HTML, nunca 200 falso) com
  hold opcional até 45 s; fila de wake prioriza prod; concorrência de acordos
  = 2 (anti-explosão de RAM/CPU); `api_always_warm` opt-in por projeto.
- `flux.toml` ganha `[api] hold_secs` e `api_always_warm`; tunnel/token movidos
  da VM para o host (specs 01/09); matriz de respostas da 03 atualizada.

**v0.1 (08/10, observações do Gabriel)**: prod 100% na VM via GitHub Actions
(template pronto), releases imutáveis + perfil estático, blue-green com drain de
jobs e scheduler com lock único, rollback sem build; cota GLOBAL de dev via
slice cgroup com sleep-to-admit, prod com limite individual; prod hiberna em
`docker pause` (< 1 s, invisível) e o worker 24/7 mantém e-mails/notificações;
Adminer (LAN-only) no lugar do phpmyadmin; painel read-only em prod por grant
SQL; `flux tool` (node/php/composer/rust efêmero na VM); envs de prod cifrados
com age + `systemd-creds --tpm2`; branch routing por worktree
(`{branch}-{name}-d.bitello.xyz`).

**Decisões centrais (a validar)**:

- Caddy estático catch-all → `fluxd` decide tudo por `Host` (wake, proxy, páginas).
- Sync = mutagen `one-way-replica` (Windows fonte, VM réplica), `.env` fora do sync.
- Estado do fluxd em SQLite (o daemon sobe antes do banco; zero dependência circular).
- Imagem do banco única: `mysql:8.4` (paridade com o WSL atual — o container
  `mariadb` atual roda MySQL 8.4, não MariaDB).
- Prod (`{name}.bitello.xyz`) nunca reconstrói banco e não dorme; dev
  (`{name}-d.bitello.xyz`) reconstrói em mutação de migration.

**O que NUNCA fazer** (acumulado das specs): publicar `ports:` de container de
projeto ou 3306; servir 500/404 cru para host gerenciado off; sync de
`vendor/`/`node_modules/`/`storage/`/`.env`; reconstruir banco de prod; dormir
`flux-db`; segredo em arquivo versionado/sincronizado.

**Próximo**: revisão do Gabriel nas perguntas em aberto restantes da [00-visao-geral](docs/specs/00-visao-geral.md)
(imagem do banco #1, Redis no guard #3, gerenciador #5; cache edge #6 e e-mail
#7 em estudo) → F1 (setup host + VM). Itens oferecidos e NÃO escolhidos:
domínio próprio do cliente (Cloudflare for SaaS), redirects na borda,
edge cache, e-mail transacional, domínio do cliente, analytics/heatmap
próprios (factíveis — analytics server-side é fácil, heatmap pede JS injetado),
kit LGPD, domínio de e-mail do cliente (fronteira: nunca).

## 2026-11-03 — Rework do dashboard (branch `agente/03-11`, worktree `.worktree/`)

Lista do Gabriel para a primeira página (dashboard) + extras, escopo fechado em
1 rodada de perguntas (o que é "comphania" virou: projetos registrados que
nunca subiram). Fatias com TRIO verde escopado `-p fluxd`:

- `a77afca` **doctor neutro**: projeto que nunca subiu (`nunca-subiu`) não é
  vermelho — `Item.neutro` (ok=true não conta no CLI; neutro=true pinta cinza
  no painel), banco ausente e assets sem build neutros SÓ quando containers
  dizem nunca-subiu.
- `71f568d` **vigia**: régua de recarga ignora `/api/*` (5 painéis + 2
  realtime reconectando não é reload de página; martelada de 3 min segue
  contando tudo).
- `79d34b6` **contratos da API**: `ip`/`host` nas linhas de evento (broadcast
  + JSON + frame SSE), `meu_ip` pela mesma régua `waf::ip_real`, curva com
  `?minutos=` (1..=1440), `ultimos15` (warns da janela + total), dashboard
  SSE acordando por evento com push coalescido ≥300 ms. **BUG**: lista de
  eventos do detalhe de projeto voltava vazia SEMPRE — `'\'` no Rust escapava
  a aspa, SQL quebrava, `unwrap_or_default` engolia (consertado + teste).
- `5d392d2` **cliente**: dashboard com curva Chart.js (24h..15m + realtime
  10m, min/média/pico, clique fixa valor), card "últimos 15 min", vigia
  legível com anomalias clicáveis, últimos eventos no formato do /events com
  badges você/host e toggle "ocultar meus eventos", projetos 6/página;
  `/projetos` nova na nav de TODAS as shells (paridade dos cards travada por
  teste); `/events` agrupa ×N só dentro de 30 min.
- docs commit: `docs/panel.md`, `docs/status.md`, este arquivo.

334 testes no fluxd. **DEPLOYADO 03/11** por ordem do Gabriel ("deploya mas não
dá merge na main"): archive da branch `agente/03-11` (LF) → `~/flux-src` →
`cargo build --release -p fluxd` 1m50s → backup
`/usr/local/bin/fluxd.bak-20261103b-rework` → stop/mv/start → `active`.
Regressão ao vivo: `/api/dashboard?minutos=10` 200 com `meu_ip` (XFF honrado),
curva com 10 buckets, `ultimos15_total` contando, eventos com `ip`; `/projetos`
303→login (guard); painel.js/chart vendidos 200 (painel.js com `projetosPage`);
via CF login 200 e `/projetos` 303; frames de `/api/dashboard/follow` e
`/api/events/follow` entregando (backlog com ip/host). Branch NÃO mergeada na
master (ordem dele).

**+1 deploy no mesmo dia (`4a8cc72`, backup
`fluxd.bak-20261103c-cachebust`)**: o primeiro deploy quebrou no celular do
Gabriel — console com `visiveis is not defined`: shell NOVA + painel.js VELHO
cacheado na CF (HIT de ~8 h; origem mandava `max-age=86400`, o padrão que
deixa 24 h de JS velho por deploy; content-length provou: 29685 na borda vs
43400 na origem). Fix de raiz: **cache-busting** — `assets::versao()` (sha256
dos bytes embutidos, 12 chars) substitui `__ASSETS_V__` nas 5 shells
(`painel.js?v=<hash>`), cache dos assets sobe pra `max-age=31536000,
immutable` (seguro agora que conteúdo novo = URL nova). Sem purge da CF: a
shell (no-store) traz a URL nova, a borda busca fresca. Provas: painel.js
versionado via CF com `visiveis`, `immutable` na origem, teste novo trava
placeholder cru.

**+1 deploy no mesmo dia (`4e96c8b`, backup
`fluxd.bak-20261103d-crashes`)**: dois crashes do rework no console dele —
(1) `snap.ultimos15_total` em x-text cru: x-show esconde mas x-text AVALIA,
snap=null na 1ª renderização estourava (guard movido pra dentro da
expressão); (2) `too much recursion` no Chart: instância guardada em
propriedade do componente → Alpine proxy-wraps o Chart → o SET `chart.data`
do update recursava com o getter interno; instância agora vive em
`curvaChart`, variável de MÓDULO (o /observe escapa porque faz
destroy+recreate, sem SET de .data no proxy — documentado no código e
travado por teste). Gabriel respondeu "Não" à pergunta sobre reverter
toggle/badges do /events: FICAM.

## 2026-11-04 — fix live_off (exit 143) achado ao vivo no painel novo

Gabriel clicou "live off" (vippers dev) no painel e o evento saiu vermelho:
`ação live_off dev em vippers: FALHOU: comando saiu com exit 143`. Causa
proposta por código e provada A/B em busybox: o cmdline do `sh -c` do exec
carrega o literal `*node*` do case, então o loop de kill varria `/proc`,
achava o PRÓPRIO shell e se matava (SIGTERM = 128+15) antes do rm/echo. O
vite morria de verdade (o wrapper do live faz o `rm -f public/hot` na morte
do npm — `compose.rs:959`), então o objetivo se cumpria; o bug era de RELATO
(evento error à toa). Bug pré-existente do master (`26570db`, fatia 6b) — o
CLI `live off` tem o MESMO script e segue sem mexer (decisão dele: só o
painel; lá o exit é ignorado). O rework não causou: só deixou o erro
VISÍVEL (card "Últimos 15 min").

`83dac38`: guard `[ "$d" = "/proc/$$" ] && continue` antes do case +
`cmd_live_off()` extraído pra fonte única do teste. Prova A/B no VM
(container busybox jogável, MESMO caminho `docker exec sh -c` do fluxd):
script velho rc=143 sem chegar no echo; script novo rc=0 + "live OFF" e o
fake node (`sh /tmp/node`) morre com o shell sobrevivendo. Teste novo
`live_off_nao_mata_o_proprio_shell` trava o guard e prova que o cmdline do
shell casa com *node* (senão o guard seria decorativo). TRIO verde escopado
`-p fluxd` (337 testes). **DEPLOYADO 04/11 por ordem dele ("conserta e
deploya")**: build 42s → backup `/usr/local/bin/fluxd.bak-20261104a-liveoff`
→ stop/mv/start `active`; strings do binary prova o guard; regressão ao
vivo painel 303 + `/api/dashboard` 401. Armadilha nova: `cargo` não está no
PATH de ssh não-login na VM — build com `bash -lc`. Nota pro painel: o
live_off do PAINEL não remove o `[live]` do flux.toml — o próximo acordar
RE-LIGA o vite (`decidir_live` só pula com hot+porta vivos); off
permanente = `flux live off` no CLI, que limpa o toml.

## 2026-11-04 (tarde) — VM degradada de novo + events v8 + botão do live de verdade

**VM degradada ~14:23 local (2º incidente em 2 dias)**: kernel com RCU
stall (serial.log: `rcu_preempt self-detected stall`, dump de tasks por
NMI, systemd-journald morto por WATCHDOG 3×). Sintoma: sshd não completa
handshake (TCP abre, morre antes do banner), journald sem logs, túnel do
watch do PC morto → reports parados (o painel do doctor só acusaria
>1h). fluxd/Caddy/CF/ICMP/mutagen-estabelecida VIVOS — travada PARCIAL.
Gabriel aprovou o restart: ACPI graceful pendurou (igual 03/11) →
poweroff → boot rápido, tudo verde; zcode-api acordou por demanda (200
na prova). Pós-boot o watch do PC estava ZUMBI (túnel morto, sem
rediscagem — PID vivo desde 03/11 06:04): kill → guard regenerou em
~10s → reports fresh. **Armadilha nova: watch do PC sem rediscagem após
queda longa do sshd — kill + guard regenera.**

**Auditoria de coleta (pedido dele: "verifica se coleta todos tipos")**:
20 escopos no DB ⊆ emissores no código (tudo que emite, chega). Cegos
declarados: (1) host-level (sshd/journald — o incidente de HOJE foi
invisível pro fluxd); (2) serviços atrás do Caddy direto (zcode-api só
aparece como wake/sleep); (3) opencode = app CLIENTE no PC alimentado
pela API — raio zero pro fluxd. Vigilância de host (probe sshd/journal/
disk pelo watch) OFERECIDA sem decisão.

**events v8 (`46b151e`)** — "mais dados do emissor e pelo menos o código
de resposta, sem ficar gordo": colunas `projeto`/`env`/`st` null-áveis;
access do router nasce com projeto/env derivados do ManagedHost UMA vez
por request; waf leva st=403; internos vazios (borda declarada).
Filtro `?projeto=` (coluna nos novos + nome citado na mensagem nas
antigas/internas — nunca encolhe histórico); detalhe do projeto casa por
coluna OU mensagem (o access cujo texto não cita o nome agora aparece);
tags de projeto clicáveis + badge de st no cliente. Estrutura de quebra:
frame_de genérico serde (EventoNovo/EventoRow serializam direto,
EventoJson redundante morto), Meta/Acesso agrupando parâmetros (clippy,
sem allow novo). **Buraco consertado**: eventosPage NUNCA leu params de
URL — os cliques do painel (?host=/?escopo=) caíam SEM filtro desde o
rework; agora URL vence localStorage.

**Botão do live de verdade (`2e7ec89`)** — botão ÚNICO na página do
projeto refletindo o estado MEDIDO (hot+porta); live_off grava INTENÇÃO
(settings `live_off_manual:{projeto}` = sha256 do flux.toml do momento)
e o acordar respeita enquanto o toml não mudar; toml mudou = intenção
expira sozinha — CLI live on convergE SEM uma linha de CLI nova.
live_on limpa a intenção (volta na hora). LiveJson.carrega off_manual e
o texto explica pro operador. (343 testes, TRIO verde nas duas fatias.)
