//! Router catch-all :8080 (03). O Caddy é estático e manda TUDO para cá; quem
//! decide por `Host` é o fluxd. Em dev, TODA resposta — inclusive proxy e
//! páginas — leva `X-Robots-Tag: noindex, nofollow, noarchive` (R22).

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::{get, post};
use flux_common::config::{GlobalConfig, ProjectToml};
use tower::ServiceExt;

use crate::AppState;
use crate::beat;
use crate::decision::{self, Action, Decision};
use crate::deploy;
use crate::docker::DockerSource;
use crate::edge::{EdgeLayer, EdgeLimits};
use crate::events;
use crate::gate;
use crate::pages;
use crate::proxy;
use crate::redroom;
use crate::sqlite_source::SqliteSource;
use crate::ui::{NOINDEX, x_robots_tag};
use crate::waf::{self, WafLayer};

/// `global` alimenta a borda R30 (teto de body vem do config, 09; o resto é
/// default da 07). Config ausente JÁ chega aqui como `GlobalConfig::default()`
/// — o warn de "usando defaults" é do `serve`, não se repete por request.
/// `panel` é o Router do painel COM auth (08) — o `Action::Panel` manda a
/// request inteira pra ele (host do painel, 03); sem auth no painel a
/// montagem aqui é proibida.
pub fn build_router(app: Arc<AppState>, global: &GlobalConfig, panel: Router) -> Router {
    Router::new()
        // Batida do overlay JS do sono (04): rota REAL no host gerenciado —
        // rota vence o fallback, então `POST /__flux/beat` NUNCA passa pelo
        // dispatch normal (decisão Host/proxy/panel); o handler zera o timer
        // e responde 204 vazio. Adaptador só desembrulha a tupla de estado:
        // axum-core não tem `FromRef` de tupla e beat.rs fica intocado.
        .route("/__flux/beat", post(beat_roteado))
        .route(
            gate::PATH,
            get(gate_pagina_roteada).post(gate_processa_roteada),
        )
        .fallback(handle)
        // A borda envolve o router inteiro: `layer` aplicado DEPOIS das rotas
        // roda ANTES do fallback — 413/429 morrem aqui, na admissão, antes da
        // decisão (03: camadas de borda como layers tower; 07/R30).
        // WAF (16) entra DEPOIS da EdgeLayer no fluxo do request: em tower a
        // ÚLTIMA `.layer` é a mais externa (roda primeiro), então EdgeLayer
        // por último = admissão (413/429) antes da inspeção do WAF; o que a
        // borda deixa passar é o que o WAF inspeciona. O WAF carrega o estado
        // para registrar o bloqueio em `events` (07) — request externo é
        // auditável por inteiro (24/10).
        .layer(WafLayer::new(Arc::clone(&app)))
        .layer(EdgeLayer::com_app(
            EdgeLimits::from_global(global),
            Arc::clone(&app),
        ))
        .with_state((app, panel))
}

/// Adaptador de estado do `POST /__flux/beat` (04): o router carrega
/// `(Arc<AppState>, Router)` e o handler de beat.rs extrai `State<Arc<AppState>>`
/// — axum-core só tem `FromRef` identidade, então a tupla é desembrulhada aqui.
/// Cooldown anti-flapping (04) quando o projeto ACORDOU — a parte da
/// política que estava escrita 2× nos braços Proxy e Wait (L5.6). Os verbos
/// de acordar ficam em cada braço de propósito: `ensure_awake` (só o app,
/// erro tratado local) no Proxy; `wake` (projeto inteiro, `Result`) no Wait.
fn cooldown_se_acordou(app: &AppState, nome: &str, env: flux_common::protocol::Env, acordou: bool) {
    if acordou {
        let _ = app
            .state
            .set_cooldown(nome, env, crate::sleep::WAKE_COOLDOWN_SECS);
    }
}

async fn beat_roteado(
    State((app, _panel)): State<(Arc<AppState>, Router)>,
    headers: axum::http::HeaderMap,
) -> Response {
    beat::beat(State(app), headers).await
}

/// Adaptadores do gate (24/10) — mesmo desenho do `beat_roteado`: o router
/// carrega a tupla `(AppState, Router)` e o handler do gate.rs extrai só o
/// estado. GET = página do desafio; POST = processamento do form (Form é
/// extrator de corpo, fica por último na assinatura).
async fn gate_pagina_roteada(
    State((app, _panel)): State<(Arc<AppState>, Router)>,
    headers: axum::http::HeaderMap,
) -> Response {
    gate::pagina(State(app), headers).await
}

async fn gate_processa_roteada(
    State((app, _panel)): State<(Arc<AppState>, Router)>,
    headers: axum::http::HeaderMap,
    form: axum::Form<gate::GateForm>,
) -> Response {
    gate::processar(State(app), headers, form).await
}

/// Teto do hold de API (`[sleep] api_hold`): tempo máximo que a request fica
/// segurada acordando o container antes de cair no fluxo normal (página de
/// espera/503 honestos). Bun acorda em segundos; 90 s cobre boot lento sem
/// pendurar cliente eternamente. (O `NOINDEX` que o master tinha aqui virou
/// `crate::ui::NOINDEX` no L4.4 — fonte única das constantes de UI.)
const WAKE_HOLD_TIMEOUT_SECS: u64 = 90;
/// Fonte da decisão: Docker quando existe (estado/alto do engine — verdade,
/// 07), SQLite como fallback (dev/testes sem engine).
enum Source<'a> {
    Docker(DockerSource<'a>),
    Sqlite(SqliteSource<'a>),
}

impl decision::HostSource for Source<'_> {
    fn project_exists(&self, name: &str) -> bool {
        match self {
            Self::Docker(s) => s.project_exists(name),
            Self::Sqlite(s) => s.project_exists(name),
        }
    }
    fn env_state(
        &self,
        name: &str,
        env: flux_common::protocol::Env,
    ) -> flux_common::protocol::ContainerState {
        match self {
            Self::Docker(s) => s.env_state(name, env),
            Self::Sqlite(s) => s.env_state(name, env),
        }
    }
    fn branch_exists(&self, name: &str, branch: &str) -> bool {
        match self {
            Self::Docker(s) => s.branch_exists(name, branch),
            Self::Sqlite(s) => s.branch_exists(name, branch),
        }
    }
    fn proxy_target(&self, name: &str, env: flux_common::protocol::Env) -> Option<String> {
        match self {
            Self::Docker(s) => s.proxy_target(name, env),
            Self::Sqlite(s) => s.proxy_target(name, env),
        }
    }
    fn release_flags(&self, name: &str) -> (bool, bool) {
        match self {
            Self::Docker(s) => s.release_flags(name),
            Self::Sqlite(s) => s.release_flags(name),
        }
    }
}

/// Dev server de pé para o projeto? O `public/hot` é o contrato (06/live):
/// o Vite o cria ao subir e o wrapper do compose o apaga na morte — a
/// existência do arquivo É o estado, sem flag paralela para dessincronizar.
/// Raiz derivada de `state_dir` (`/srv/flux/state` → irmão `projects`) para
/// não duplicar caminho no AppState; sem `state_dir` (testes/dev host) o
/// live fica desligado.
fn live_ativo(app: &AppState, name: &str) -> bool {
    app.state_dir
        .as_ref()
        .and_then(|p| p.parent())
        .is_some_and(|p| p.join("projects").join(name).join("public/hot").is_file())
}

async fn handle(State((app, panel)): State<(Arc<AppState>, Router)>, req: Request) -> Response {
    let started = std::time::Instant::now();
    let (mut parts, body) = req.into_parts();

    let host_raw = parts
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_owned())
        .or_else(|| parts.uri.host().map(|h| h.to_owned()))
        .unwrap_or_default();
    let path = parts.uri.path().to_owned();
    // Rastro do access (24/10): path COM query — payload de SQLi/scanner na
    // query é exatamente o que a auditoria precisa ver. Decisão e WAF seguem
    // com o path puro; a query só entra no log.
    let path_log = match parts.uri.query() {
        Some(q) if !q.is_empty() => format!("{path}?{q}"),
        _ => path.clone(),
    };
    let wants_json = decision::wants_json(parts.headers.get(header::ACCEPT), &path);
    let method = parts.method.clone();
    let connect = connect_ip(&parts);
    // Origem do request (24/10) capturada UMA vez, ANTES de qualquer braço
    // do dispatch: os headers do dump são os ORIGINAIS (o Proxy insere
    // x-forwarded-host/proto no caminho, e `parts` é consumido nos braços
    // Panel/Deploy). Externo pela MESMA régua do WAF — fonte única. O IP
    // real vai na coluna `events.ip` (v6) — o vigia agrega por ele.
    let ip_txt = waf::ip_real(&parts.headers, connect)
        .map(|i| i.to_string())
        .unwrap_or_default();
    let origem = events::origem_de(
        &parts.headers,
        waf::fonte_externa(&parts.headers, connect),
        &ip_txt,
    );

    let src = match &app.docker {
        Some(d) => Source::Docker(DockerSource::new(d.clone(), &app.state)),
        None => Source::Sqlite(SqliteSource::new(&app.state)),
    };
    let Decision { host, mut action } =
        decision::decide(&host_raw, &path, wants_json, &app.domain, &src);

    // Emissor do access (schema v8, 04/11): projeto/env derivados do
    // ManagedHost UMA vez — fonte única (`projeto_do_host`), sem re-parse
    // dentro do events.rs. Host desconhecido = sem projeto e sem env (não
    // é "prod" — é nada).
    let ev_projeto_opt = projeto_do_host(&host);
    let ev_projeto = ev_projeto_opt.as_deref().unwrap_or("");
    let ev_env = if ev_projeto_opt.is_some() && host.is_dev() {
        "dev"
    } else if ev_projeto_opt.is_some() {
        "prod"
    } else {
        ""
    };

    // Redroom (21/10): modo de contenção GLOBAL — ligado, TODO request que
    // chega neste router (túnel Cloudflare, rede local, host gerenciado ou
    // não, painel público e rota de deploy inclusos) recebe a página estática
    // ANTES de qualquer proxy/wake: nada é acordado, proxyado ou servido — a
    // pilha inteira fica intocável (pedido do Gabriel: generalista). O
    // controle não cai junto: :7420/:7421 são listeners próprios (lib.rs) e
    // o projeto do PLANO DE CONTROLE (redroom::PROJETO_CONTROLE — a API que
    // alimenta o Claude Code) fica de pé pelo MESMO motivo; é por ali que o
    // modo se desliga. O decide() acima é leitura pura de estado — o gate
    // fica DEPOIS dele só para resolver o host e aplicar a exceção; nenhum
    // efeito colateral acontece antes daqui. Rastro individual fica no
    // events::access (503) e o por-request em debug; o toggle em si é evento
    // da API (`POST /redroom`).
    if redroom::ativo(&app.state)
        && projeto_do_host(&host).as_deref() != Some(redroom::PROJETO_CONTROLE)
    {
        tracing::debug!(target: "redroom", host = %host_raw, path, "redroom: request retido na página de contenção");
        let r = redroom::resposta();
        events::access(
            &app.state,
            &events::Acesso {
                host: &host_raw,
                method: method.as_str(),
                path: &path_log,
                status: r.status().as_u16(),
                dur_ms: started.elapsed().as_millis(),
                origem: &origem,
                projeto: ev_projeto,
                env: ev_env,
            },
        );
        return r;
    }

    // Gate do dev (24/10, evolução do mesmo dia): host de dev NÃO é público.
    // Fonte fora da allowlist LAN — a MESMA régua do WAF (`waf::fonte_externa`:
    // cf-connecting-ip > XFF > ConnectInfo) — cai na régua do desafio do
    // gate.rs: IP BANIDO = 403 de bloqueio; IP CONFIÁVEL (senha certa, 30
    // dias) = segue o fluxo normal; IP NOVO = página HTML pura de senha
    // (Turnstile no form quando configurado) — SEM acordar container. Toda
    // passagem fica no access com o dump de headers. Exceção ÚNICA: o plano
    // de controle (zcode-api) — o túnel público é o caminho do Claude Code
    // (mesma exceção do redroom). O desafio em si mora na rota real
    // `/__flux/gate` (acima), que vence este fallback.
    if host.is_dev()
        && projeto_do_host(&host).as_deref() != Some(redroom::PROJETO_CONTROLE)
        && waf::fonte_externa(&parts.headers, connect)
    {
        match gate::estado_ip(&app.state, &ip_txt) {
            gate::EstadoIp::Banido => {
                tracing::debug!(target: "gate", host = %host_raw, path, "dev: request de IP banido");
                let r = gate::resposta_bloqueado();
                events::access(
                    &app.state,
                    &events::Acesso {
                        host: &host_raw,
                        method: method.as_str(),
                        path: &path_log,
                        status: r.status().as_u16(),
                        dur_ms: started.elapsed().as_millis(),
                        origem: &origem,
                        projeto: ev_projeto,
                        env: ev_env,
                    },
                );
                return r;
            }
            gate::EstadoIp::Livre => {
                tracing::debug!(target: "gate", host = %host_raw, path, "dev: IP externo novo → desafio de senha");
                let r =
                    gate::resposta_desafio(&path_log, &gate::turnstile_config(&app.state), None);
                events::access(
                    &app.state,
                    &events::Acesso {
                        host: &host_raw,
                        method: method.as_str(),
                        path: &path_log,
                        status: r.status().as_u16(),
                        dur_ms: started.elapsed().as_millis(),
                        origem: &origem,
                        projeto: ev_projeto,
                        env: ev_env,
                    },
                );
                return r;
            }
            gate::EstadoIp::Confiavel => {} // confiança de 30 dias: fluxo normal
        }
    }

    // Hold de API (`[sleep] api_hold`, 18/10): projeto dormindo/subindo com a
    // flag ligada NÃO devolve página de espera/503 — a request é SEGURA aqui
    // enquanto o container acorda e a porta responde, e a decisão é refeita
    // com o estado novo. IDEs quebram com recusa, toleram espera (pedido do
    // Gabriel p/ zcode-api). Default OFF: sem a flag, nenhum projeto muda.
    if matches!(action, Action::Wait { .. } | Action::ApiWaking { .. })
        && let Some(nome) = projeto_do_host(&host)
        && api_hold_ativo(&app.state, &nome)
        && let Some(d) = app.docker.clone()
    {
        let env = host_env(&host);
        use crate::decision::HostSource as _;
        let _ = app.state.touch_interaction(&nome, env);
        // `acordador` só consulta o estado no laço de espera; o wake em si é
        // o de todo o fluxd (religa + confirmação pós-wake).
        let acordador = DockerSource::new(d, &app.state);
        let confirmacao = std::time::Duration::from_secs(crate::docker::CONFIRMACAO_WAKE_SECS);
        if let Err(e) = crate::docker::wake_com_confirmacao(&app, &nome, env, confirmacao).await {
            tracing::warn!("hold: wake de {nome} falhou: {e}");
        }
        let prazo =
            std::time::Instant::now() + std::time::Duration::from_secs(WAKE_HOLD_TIMEOUT_SECS);
        let mut acordou = false;
        while std::time::Instant::now() < prazo {
            if matches!(
                acordador.env_state(&nome, env),
                flux_common::protocol::ContainerState::Awake
                    | flux_common::protocol::ContainerState::Paused
            ) {
                acordou = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        if acordou {
            let _ = app
                .state
                .set_cooldown(&nome, env, crate::sleep::WAKE_COOLDOWN_SECS);
            let Decision { action: nova, .. } =
                decision::decide(&host_raw, &path, wants_json, &app.domain, &src);
            // Container RUNNING ainda não é app pronto: com Proxy em mãos,
            // espera a porta TCP viva (mesmo probe do live, 06) antes de
            // assumir a ação — boot do processo ainda em curso devolve o
            // fluxo original, nunca conexão recusada no cliente.
            if let Action::Proxy { target, .. } = &nova {
                let alvo = target.clone();
                let (ip, porta) = match alvo.rsplit_once(':') {
                    Some((i, p)) => (i.to_owned(), p.parse::<u16>().unwrap_or(80)),
                    None => (alvo.clone(), 80),
                };
                while std::time::Instant::now() < prazo {
                    if crate::compose::porta_tcp_viva(&ip, porta).await {
                        action = nova;
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                if !matches!(action, Action::Proxy { .. }) {
                    tracing::warn!(
                        "hold: porta de {nome} ({alvo}) não abriu em tempo — segue fluxo normal"
                    );
                }
            } else {
                action = nova;
            }
        } else {
            tracing::warn!(
                "hold: {nome} não acordou em {WAKE_HOLD_TIMEOUT_SECS}s — segue fluxo normal"
            );
        }
    }

    let mut resp = match action {
        Action::Proxy { name, target, .. } => {
            let env = host_env(&host);
            // Request proxyado É sinal de interação (04): zera o timer.
            let _ = app.state.touch_interaction(&name, env);
            // Paused/parado acorda ANTES do forward (prod pausado é invisível,
            // < 1 s — 11; erros são logados e o forward reavalia).
            if let Some(d) = &app.docker {
                let src = DockerSource::new(d.clone(), &app.state);
                let acordou = src.ensure_awake(&name, env).await;
                // Acabou de acordar: cooldown anti-flapping (04).
                cooldown_se_acordou(&app, &name, env, acordou);
            }
            // X-Forwarded (03): o forward reescreve o HOST para o IP do
            // container — sem o original em X-Forwarded-Host, o Laravel
            // monta url()/rotas com o IP interno (http://172.18.0.4/signin)
            // que o browser do dev não alcança. O projeto confia no proxy
            // (trustProxies) e usa o host público. Proto é sempre https:
            // na frente do fluxd só existe o TLS do Caddy.
            if let Ok(hv) = HeaderValue::from_str(&host_raw) {
                parts.headers.insert(
                    axum::http::header::HeaderName::from_static("x-forwarded-host"),
                    hv,
                );
                parts.headers.insert(
                    axum::http::header::HeaderName::from_static("x-forwarded-proto"),
                    HeaderValue::from_static("https"),
                );
            }
            // Live same-origin (06/live, método do devserver velho): com o
            // dev server de pé (`public/hot` é o contrato do Vite — nasce
            // com ele, o wrapper do compose apaga na morte), os prefixos do
            // vite no host `-d` vão para a :5173 do MESMO container. Assets
            // e HMR saem pelo próprio domínio, sem cross-origin/CORS; tudo
            // que não é path do vite (Laravel, Livewire, `public/`) segue
            // pro frankenphp intacto. Pedido com `Upgrade` usa o túnel ws.
            // Hot órfão EM TEMPO REAL (npm morreu com SIGKILL — o wrapper
            // não rodou o rm): :5173 não responde → limpa o hot e CAI PRO
            // FRANKENPHP (build) em vez de devolver página failed para um
            // path de módulo — MIME text/html derruba CSS e Alpine inteiros.
            let mut target = target;
            let mut upgrade = None;
            if host.is_dev() && decision::eh_path_vite(&path) && live_ativo(&app, &name) {
                let ip = target
                    .rsplit_once(':')
                    .map(|(ip, _)| ip.to_owned())
                    .unwrap_or_else(|| target.clone());
                if crate::compose::porta_tcp_viva(&ip, decision::VITE_PORT).await {
                    target = format!("{ip}:{}", decision::VITE_PORT);
                    // OnUpgrade mora nas extensions do request: retirar ANTES
                    // do forward — o `into_parts` já aconteceu no topo.
                    upgrade = parts.extensions.remove::<hyper::upgrade::OnUpgrade>();
                    if upgrade.is_some() {
                        tracing::debug!(host = %host_raw, path, "ws do HMR → {target}");
                    }
                } else if let Some(r) = crate::compose::raiz_arvore(&app, &name) {
                    match std::fs::remove_file(r.join("public/hot")) {
                        Ok(()) => {
                            tracing::warn!(host = %host_raw, "dev server morto com hot órfão — hot removido, build assumindo")
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => tracing::warn!("falha removendo hot órfão: {e}"),
                    }
                }
            }
            // Upgrade de QUALQUER path (28/12: o websocket do Reverb só tinha
            // túnel no ramo do vite; o resto caía no `forward`, que remove
            // Connection/Upgrade → handshake 500 e a página presa no polling).
            // Sem OnUpgrade nas extensions (conexão sem upgrade) segue o
            // forward comum — o router nunca devolve um 101 que não tunela.
            if upgrade.is_none() && proxy::pede_upgrade(&parts.headers) {
                upgrade = parts.extensions.remove::<hyper::upgrade::OnUpgrade>();
                if upgrade.is_some() {
                    tracing::debug!(host = %host_raw, path, "ws → {target}");
                }
            }
            let encaminhado = if upgrade.is_some() {
                proxy::forward_ws(&app.http, parts, body, &target, upgrade).await
            } else {
                proxy::forward(&app.http, parts, body, &target).await
            };
            match encaminhado {
                Ok(r) => r,
                Err(e) => {
                    // Upstream falhou → reavalia estado: página "falhou" ou 503
                    // JSON; NUNCA 502 cru (matriz 03).
                    tracing::warn!(host = %host_raw, target = %target, "upstream falhou: {e}");
                    if wants_json {
                        pages::api_failed()
                    } else {
                        pages::failed(
                            &name,
                            host.is_dev(),
                            logo_do_projeto(&app.state, &name).as_deref(),
                        )
                    }
                }
            }
        }
        Action::Wait { name, phase } => {
            let env = host_env(&host);
            let _ = app.state.touch_interaction(&name, env);
            // Página de espera dispara o wake (03: "docker start + página de
            // espera") — em background, o refresh do navegador colhe o resultado.
            if let Some(d) = &app.docker {
                let d = d.clone();
                let st = Arc::clone(&app);
                let env = host_env(&host);
                let nome = name.clone();
                tokio::spawn(async move {
                    let confirmacao =
                        std::time::Duration::from_secs(crate::docker::CONFIRMACAO_WAKE_SECS);
                    match crate::docker::wake_com_confirmacao(&st, &nome, env, confirmacao).await {
                        Ok(acordou) => {
                            cooldown_se_acordou(&st, &nome, env, acordou);
                            // Feature 19/10: acordou = religa o live de dev
                            // (o stop do sono matou o vite junto; antes só o
                            // `flux up` religava e o site voltava sem HMR).
                            // Idempotente (decidir_live) e NUNCA afeta o
                            // request: erro é evento warn lá dentro. Só dev:
                            // live é contrato de `[dev] live`.
                            if env == flux_common::protocol::Env::Dev {
                                crate::compose::religar_live_pos_acordar(
                                    &st.state, &st, &d, &nome, env,
                                )
                                .await;
                            }
                        }
                        Err(e) => tracing::warn!("wake de {nome} falhou: {e}"),
                    }
                });
            }
            pages::wait(
                &name,
                phase,
                host.is_dev(),
                logo_do_projeto(&app.state, &name).as_deref(),
            )
        }
        Action::Failed { name } => pages::failed(
            &name,
            host.is_dev(),
            logo_do_projeto(&app.state, &name).as_deref(),
        ),
        Action::BranchMissing { name, branch } => pages::branch_missing(
            &name,
            &branch,
            host.is_dev(),
            logo_do_projeto(&app.state, &name).as_deref(),
        ),
        Action::ApiWaking { retry_after } => pages::api_waking(retry_after),
        Action::ApiFailed => pages::api_failed(),
        Action::NotFound => pages::not_found(&host_raw),
        // Painel real com auth (08): a request inteira vai pro Router do
        // painel — sessão/guard/login são coisa dele. A resposta volta para o
        // rastro comum abaixo (log de acesso + noindex quando dev — painel
        // já é noindex pelas próprias respostas, R22).
        Action::Panel => {
            let req = Request::from_parts(parts, body);
            panel
                .clone()
                .oneshot(req)
                .await
                .expect("Router do painel é infalível (Infallible)")
        }
        // Rota pública de deploy (10/F4), SÓ no host do painel. Gate da flag
        // PRIMEIRO: `[deploy] public_route` ausente/false = o path NÃO existe
        // (404 brandiado do host) — desligar a flag é o rollback da fase.
        // Ligada, o handler cuida de método/rate/auth/corpo (deploy.rs) e a
        // resposta segue para o rastro comum abaixo.
        Action::Deploy { name } => {
            if !app.deploy_public {
                pages::not_found(&host_raw)
            } else {
                deploy::deploy(Arc::clone(&app), name, Request::from_parts(parts, body)).await
            }
        }
        Action::ServeRobots(r) => pages::robots(&r, &app.domain),
        Action::ServeSitemap(s) => pages::sitemap(&s, &app.domain),
    };

    if host.is_dev() {
        resp.headers_mut()
            .insert(x_robots_tag(), HeaderValue::from_static(NOINDEX));
    }

    events::access(
        &app.state,
        &events::Acesso {
            host: &host_raw,
            method: method.as_str(),
            path: &path_log,
            status: resp.status().as_u16(),
            dur_ms: started.elapsed().as_millis(),
            origem: &origem,
            projeto: ev_projeto,
            env: ev_env,
        },
    );
    resp
}

/// IP de origem da conexão (extensão do `ConnectInfo` do serve) — `None` em
/// oneshot de teste. A classificação LAN/externo NUNCA é feita daqui: é
/// sempre `waf::fonte_externa` (mesma régua, fonte única).
fn connect_ip(parts: &axum::http::request::Parts) -> Option<std::net::IpAddr> {
    parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|axum::extract::ConnectInfo(a)| a.ip())
}

/// Ambiente da ação corrente — só chega aqui para hosts gerenciados
/// (Prod/Dev); painel e desconhecido não tomam caminho de proxy/wake.
/// `[branding] logo_url` do TOML gravado (15) para as páginas de espera/falha.
/// TOML ausente, quebrado ou sem logo = None — a página segue sem marca, o
/// erro real de parse já vive no registro/painel (nunca 500 por causa de
/// decoração).
fn logo_do_projeto(state: &crate::state::State, name: &str) -> Option<String> {
    let src = state.project_toml(name).ok().flatten()?;
    ProjectToml::parse_str(&src)
        .ok()?
        .branding?
        .logo_url()
        .map(str::to_owned)
}

fn host_env(host: &flux_common::host::ManagedHost) -> flux_common::protocol::Env {
    match host {
        flux_common::host::ManagedHost::Dev { .. } => flux_common::protocol::Env::Dev,
        // Host custom de `[domains]` (09) carrega o próprio ambiente.
        flux_common::host::ManagedHost::Custom { dev: true, .. } => flux_common::protocol::Env::Dev,
        _ => flux_common::protocol::Env::Prod,
    }
}

/// Projeto de um host gerenciado — painel e desconhecido não têm (só eles
/// interessam ao hold, que roda depois de uma decisão Wait/ApiWaking).
fn projeto_do_host(host: &flux_common::host::ManagedHost) -> Option<String> {
    match host {
        flux_common::host::ManagedHost::Prod { name }
        | flux_common::host::ManagedHost::Dev { name, .. }
        | flux_common::host::ManagedHost::Custom { name, .. }
        | flux_common::host::ManagedHost::Vite { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// Flag por projeto (`[sleep] api_hold`): TOML ausente/quebrado/sem a chave =
/// `false` — igual ao logo (15), decoração nunca vira 500.
fn api_hold_ativo(state: &crate::state::State, name: &str) -> bool {
    state
        .project_toml(name)
        .ok()
        .flatten()
        .and_then(|src| ProjectToml::parse_str(&src).ok())
        .and_then(|t| t.sleep)
        .and_then(|s| s.api_hold)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use flux_common::protocol::Env;

    use crate::panel;
    use crate::panel_auth;
    use crate::state::State;

    /// Router completo (mesma montagem do `serve`: painel + edge + waf + beat)
    /// sobre estado em memória, sem Docker.
    fn router_com(app: &Arc<AppState>) -> Router {
        let auth = std::sync::Arc::new(panel_auth::PanelAuth::novo());
        let painel = panel::build_panel(std::sync::Arc::clone(app), auth);
        build_router(std::sync::Arc::clone(app), &GlobalConfig::default(), painel)
    }

    fn app() -> Arc<AppState> {
        Arc::new(AppState::new(
            State::in_memory().unwrap(),
            &GlobalConfig::default(),
            None,
        ))
    }

    fn req(host: &str, path: &str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(format!("http://{host}{path}"))
            .header(header::HOST, host)
            .header(header::ACCEPT, "application/json")
            .body(Body::empty())
            .unwrap()
    }

    /// `POST /__flux/beat` é rota REAL: vence o fallback e o host gerenciado
    /// dev mantém o projeto acordado (04) — 204 e `last_interaction` tocada.
    #[tokio::test]
    async fn beat_e_rota_real_e_toca_o_timer_do_dev() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        // Beat de browser chega PELO Caddy (XFF da LAN) — sem XFF/ConnectInfo
        // (oneshot nu) a fonte é indistinguível de externa e o gate retém.
        let mut r = req("vipers-d.bitello.xyz", "/__flux/beat");
        r.headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("192.168.140.1"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "beat de host gerenciado: 204 vazio"
        );
        let (last, _, _, _) = app.state.sleep_row("vipers", Env::Dev).unwrap();
        assert!(last.is_some(), "beat zera o timer (touch_interaction, 04)");
    }

    /// Hold de API (18/10): a flag `[sleep].api_hold` é lida do TOML gravado;
    /// projeto sem a chave (ou inexistente) fica OFF — comportamento atual.
    #[test]
    fn api_hold_ativo_le_flag_do_toml_gravado() {
        let app = app();
        app.state
            .register_project(
                "zcode-api",
                "name = \"zcode-api\"\n[sleep]\napi_hold = true\n",
                "h",
            )
            .unwrap();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        assert!(api_hold_ativo(&app.state, "zcode-api"), "flag ligada");
        assert!(
            !api_hold_ativo(&app.state, "vipers"),
            "sem a chave = OFF (default)"
        );
        assert!(!api_hold_ativo(&app.state, "fantasma"));
    }

    /// Host NÃO gerenciado no beat → 404 SEM tocar nada (rota responde antes
    /// do dispatch, e o handler do beat filtra painel/fantasma).
    #[tokio::test]
    async fn beat_de_host_desconhecido_e_404_sem_tocar_nada() {
        let app = app();
        let router = router_com(&app);

        let resp = router
            .oneshot(req("zzz.bitello.xyz", "/__flux/beat"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    /// WAF montado DEPOIS da EdgeLayer: request de tamanho normal passa pela
    /// borda e é BLOQUEADO na inspeção — padrão SQLI na query, sem IP na
    /// allowlist (oneshot sem ConnectInfo/XFF = fail-closed, 16) → 403 JSON
    /// antes de chegar ao fallback (que responderia 404 brandiado).
    #[tokio::test]
    async fn waf_bloqueia_injecao_antes_do_dispatch_normal() {
        let app = app();
        let router = router_com(&app);

        let resp = router
            .oneshot(req("zzz.bitello.xyz", "/?q=union%20select"))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "padrão SQLI externo leva 403 do WAF"
        );
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let corpo = String::from_utf8_lossy(&bytes);
        assert!(corpo.contains("blocked"), "corpo JSON do bloqueio: {corpo}");
    }

    /// Rota pública de deploy (10/F4) com flag LIGADA: no host do painel o
    /// path vive — sem Bearer o handler responde 401 (a rota existe e fecha).
    #[tokio::test]
    async fn deploy_com_flag_ligada_responde_no_host_do_painel() {
        let cfg = GlobalConfig::parse_str("[deploy]\npublic_route = true\n").unwrap();
        let app = Arc::new(AppState::new(State::in_memory().unwrap(), &cfg, None));
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        let resp = router
            .oneshot(req("flux.bitello.xyz", "/api/projects/vipers/deploy"))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "flag ligada: rota existe e fecha sem token"
        );
    }

    /// Flag DESLIGADA (default): o mesmo path no host do painel é 404
    /// brandiado — a rota NÃO existe para o router (rollback = desligar flag).
    /// Em host de projeto o path NUNCA foi da rota: segue proxyando o
    /// container (comportamento atual, prova contra vazamento da rota).
    #[tokio::test]
    async fn deploy_sem_flag_some_em_404_brandiado() {
        let app = app(); // GlobalConfig::default() → deploy_public = false
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        let resp = router
            .oneshot(req("flux.bitello.xyz", "/api/projects/vipers/deploy"))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "flag desligada: rota some"
        );
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let corpo = String::from_utf8_lossy(&bytes);
        assert!(
            corpo.contains("flux.bitello.xyz"),
            "404 brandiado do host do painel: {corpo}"
        );

        // API de controle :7420 intocada (corte 11): sem token, rota de
        // controle existe e fecha 503/401 — nunca 404 de rota pública.
        let api = crate::api::build_api(Arc::clone(&app));
        let resp = api
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("http://127.0.0.1:7420/projects")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        assert!(
            status == StatusCode::SERVICE_UNAVAILABLE || status == StatusCode::UNAUTHORIZED,
            "API de controle segue fechada SEM token: {status}"
        );
    }

    /// Redroom (21/10) LIGADO: o router INTEIRO atrás da página estática —
    /// host desconhecido, host gerenciado, com ou sem o marcador do túnel
    /// (generalista, sem exceção por origem). O request MORRE antes da
    /// decisão: o 404 brandiado jamais aparece; a resposta é HTML mesmo com
    /// `Accept: json` (contenção não negocia).
    #[tokio::test]
    async fn redroom_ligado_segura_todo_request_na_pagina() {
        let app = app();
        crate::redroom::definir(&app.state, true).unwrap();
        let router = router_com(&app);

        for host in ["zzz.bitello.xyz", "vipers-d.bitello.xyz"] {
            let resp = router
                .clone()
                .oneshot(req(host, "/qualquer/path"))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "host {host}: contenção antes da decisão"
            );
            assert_eq!(
                resp.headers().get(header::CONTENT_TYPE).unwrap(),
                "text/html; charset=utf-8",
                "contenção é HTML mesmo com Accept json"
            );
            let corpo = http_body_util::BodyExt::collect(resp.into_body())
                .await
                .unwrap()
                .to_bytes();
            let corpo = String::from_utf8_lossy(&corpo);
            assert!(corpo.contains("MODO REDROOM"), "corpo: {corpo}");
        }

        // Com o marcador do túnel Cloudflare: idêntico — a origem não muda
        // nada (o corte não distingue CF de LAN).
        let mut r = req("zzz.bitello.xyz", "/");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// A ÚNICA exceção: o plano de controle (`PROJETO_CONTROLE` = zcode-api)
    /// segue servindo com redroom ligado — a API que alimenta o Claude Code
    /// é o que conserta a tempestade (AGENTS.md: NUNCA derrubar).
    #[tokio::test]
    async fn redroom_ligado_plano_de_controle_zcode_api_segue_de_pe() {
        let app = app();
        app.state
            .register_project("zcode-api", "name = \"zcode-api\"", "h")
            .unwrap();
        crate::redroom::definir(&app.state, true).unwrap();
        let router = router_com(&app);

        let resp = router
            .oneshot(req("zcode-api-d.bitello.xyz", "/v1/messages"))
            .await
            .unwrap();
        // Sem Docker no teste, a decisão normal para o projeto registrado é
        // a falha de API (503 JSON do contrato) — o que importa é que NÃO é
        // a página de contenção: o request passou pelo gate e correu o fluxo
        // normal de decisão.
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "plano de controle corre o fluxo normal (JSON de API), não a página"
        );
        let corpo = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let corpo = String::from_utf8_lossy(&corpo);
        assert!(!corpo.contains("MODO REDROOM"), "corpo: {corpo}");
    }

    /// Redroom DESLIGADO (default): o marcador do túnel não faz nada — o
    /// fluxo normal vale (404 brandiado de host desconhecido), prova de que
    /// o gate é inerte com a flag fora do ar.
    #[tokio::test]
    async fn redroom_desligado_mantem_o_fluxo_normal_ate_com_marcador_do_tunel() {
        let app = app(); // sem chave na settings = OFF
        let router = router_com(&app);

        let mut r = req("zzz.bitello.xyz", "/");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "fluxo normal");
    }

    /// `POST /__flux/beat` é rota REAL (vence o fallback) e NÃO passa pelo
    /// gate de propósito: 204 sem tocar container — inofensivo sob contenção
    /// (o overlay só existe em página servida, então os beats morrem sozinhos).
    #[tokio::test]
    async fn beat_sob_redroom_segue_204_sem_tocar_nada() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        crate::redroom::definir(&app.state, true).unwrap();
        let router = router_com(&app);

        let mut r = req("vipers-d.bitello.xyz", "/__flux/beat");
        r.headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("192.168.140.1"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "beat é rota real: contenção do fallback não o alcança"
        );
    }

    /// Gate do dev (24/10): host `-d` com fonte de FORA SEM confiança =
    /// página HTML PURA de desafio (401, CSP restritiva) — sem acordar nada.
    /// A auditoria fica no log: o access gravado carrega `hdrs[...]` com o
    /// dump completo (request externo = 100% auditável).
    #[tokio::test]
    async fn dev_host_externo_sem_confianca_recebe_desafio() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        let mut r = req("vipers-d.bitello.xyz", "/cms?x=1");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "IP externo novo = desafio de senha"
        );
        assert!(
            resp.headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_some(),
            "desafio sai com CSP restritiva"
        );

        let msg: String = app
            .state
            .with(|c| {
                c.query_row(
                    "SELECT message FROM events WHERE scope='access' ORDER BY id DESC LIMIT 1",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        for pedaco in [
            "POST /cms?x=1", // query entra no log (helper req() é POST)
            "401",
            "host=vipers-d.bitello.xyz",
            "hdrs[",
            "cf-connecting-ip=203.0.113.9",
        ] {
            assert!(msg.contains(pedaco), "access sem `{pedaco}`: {msg}");
        }
    }

    /// Mesmo host `-d`, fonte externa CONFIÁVEL (senha já aceita, 30 dias) =
    /// fluxo normal — o desafio é só para IP novo.
    #[tokio::test]
    async fn dev_host_externo_confiavel_passa_pelo_gate() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        crate::gate::confiar(&app.state, "203.0.113.9", crate::gate::DIAS_CONFIANCA).unwrap();
        let router = router_com(&app);

        let mut r = req("vipers-d.bitello.xyz", "/cms");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        // Helper req() negocia JSON — sem Docker, dev dormindo = ApiWaking
        // (contrato 12, 503 + Retry-After). O que importa: NÃO é desafio.
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "confiável corre o fluxo normal"
        );
        assert_ne!(resp.headers().get(header::RETRY_AFTER), None);
    }

    /// IP BANIDO no host `-d` = 403 de bloqueio, mesmo com a senha certa no
    /// corpo — o ban vence tudo (o processamento do form é que valida, na
    /// rota real; aqui é o corte do fallback).
    #[tokio::test]
    async fn dev_host_banido_recebe_403_de_bloqueio() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        for _ in 0..crate::gate::TETO_TENTATIVAS {
            crate::gate::registrar_falha(&app.state, "203.0.113.9").unwrap();
        }
        let router = router_com(&app);

        let mut r = req("vipers-d.bitello.xyz", "/cms");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "banido = bloqueado");
    }

    /// Mesmo host `-d` com fonte da LAN (XFF do Caddy) = fluxo normal — o
    /// gate só corta fora da allowlist (192.168.140.0/24 + loopback).
    #[tokio::test]
    async fn dev_host_da_lan_passa_pelo_gate() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        let mut r = req("vipers-d.bitello.xyz", "/cms");
        r.headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("192.168.140.1"));
        let resp = router.oneshot(r).await.unwrap();
        // O helper req() negocia JSON (Accept) — sem Docker, dev dormindo
        // devolve o ApiWaking do contrato 12 (503 JSON + Retry-After). O que
        // importa: NÃO é o 404 do gate — o request correu o fluxo normal.
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "LAN passa pelo gate: ApiWaking do contrato (503), não 404 brandiado"
        );
        assert_ne!(
            resp.headers().get(header::RETRY_AFTER),
            None,
            "503 de API acordando traz Retry-After"
        );
    }

    /// Host de PROD não é alcançado pelo gate: público por natureza, de fora
    /// ou de dentro o fluxo é o mesmo.
    #[tokio::test]
    async fn prod_host_externo_nao_e_bloqueado_pelo_gate_de_dev() {
        let app = app();
        app.state
            .register_project("vipers", "name = \"vipers\"", "h")
            .unwrap();
        let router = router_com(&app);

        let mut r = req("vipers.bitello.xyz", "/");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "prod segue público: ApiWaking do fluxo normal, não 404 do gate"
        );
    }

    /// A exceção ÚNICA do gate: o plano de controle (zcode-api) segue
    /// alcançável pelo túnel — é o caminho do Claude Code/Desktop.
    #[tokio::test]
    async fn zcode_api_dev_externo_segue_de_pe() {
        let app = app();
        app.state
            .register_project("zcode-api", "name = \"zcode-api\"", "h")
            .unwrap();
        let router = router_com(&app);

        let mut r = req("zcode-api-d.bitello.xyz", "/v1/messages");
        r.headers_mut()
            .insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.9"));
        let resp = router.oneshot(r).await.unwrap();
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/json",
            "plano de controle corre o fluxo normal (JSON de API), não 404 do gate"
        );
    }
}
