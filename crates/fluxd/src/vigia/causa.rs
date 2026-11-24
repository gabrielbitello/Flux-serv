//! Causa da anomalia + auto-remediação (16/11 — pedido do Gabriel depois do
//! segundo loop de reload do dia): "o painel só identifica a martelada, mas
//! ele deveria ajudar a diagnosticar e, se for conserto fácil tipo matar um
//! zumbi, aplicar sozinho". Fatia 1 = [`classificar`] roda junto de cada
//! alerta de ws/martelada e grava UM evento `vigia-causa` dizendo a causa
//! provável com a prova colada no texto. Fatia 2 = [`auto_fix`] roda no
//! sampler e aplica a remediação da WHITELIST só quando a causa persiste
//! [`AUTO_FIX_MIN_SECS`]s — causa desconhecida e loop pós-wake NUNCA são
//! remediados (o pós-wake auto-resolve: churn do túnel do PC, 16/11 05:31).
//!
//! O classificador é SQLite puro (testável sem engine); o auto-fix recebe o
//! engine porque remediar live é `docker exec`. Causa conhecida vira estado
//! em `settings` (`vigia_causa|{projeto}` = `causa|primeiro_visto`) — o
//! auto-fix consome e limpa. Toggle por projeto: `vigia_auto_fix|{projeto}`
//! = "off" desliga; ausente = ligado (padrão do `vigia_base|`).

use rusqlite::OptionalExtension;

use crate::state::State;

/// Segundos entre a classificação inicial e a remediação automática. Pedido
/// do Gabriel: "se eu não arrumar o problema em tipo uns 5 min".
pub const AUTO_FIX_MIN_SECS: i64 = 300;

/// Janela que prova a anomalia AINDA ativa no momento do auto-fix: um alerta
/// `anomalia` nos últimos 240 s (2 ciclos do sampler). Sem isso, causa que
/// auto-resolveu no intervalo ganharia remediação redundante.
const AINDA_ATIVA_SECS: i64 = 240;

/// Causas elegíveis a remediação. `vite-duplicado`: o religar disparou o dev
/// server mais de uma vez (o extra nasce na 5174 fora do roteamento —
/// incidente 16/11 17:26). `hot-orfao`: hot removido na janela e o tráfego
/// continua anômalo — o dev server segue doente pós-limpeza. Ambos têm o
/// MESMO conserto determinístico: matar todo `vite` do container e subir UM
/// (compose::reiniciar_live).
const WHITELIST: [&str; 2] = ["vite-duplicado", "hot-orfao"];

pub const CHAVE_CAUSA: &str = "vigia_causa|";
pub const CHAVE_AUTO_FIX: &str = "vigia_auto_fix|";

/// Janela de graça pós-wake: anomalia que começa até 150 s depois do último
/// evento `wake` do projeto é churn de reconexão (túnel do PC religando as
/// conexões que a morte da VM quebrou — 16/11 05:31, ~47 s de cortes e
/// auto-resolve). 150 s = churn provado (~47 s) + teto de 2 ciclos do sampler.
const JANELA_POS_WAKE_SECS: i64 = 150;

/// Causa classificada da anomalia de um projeto.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Causa {
    /// Segundo+ `disparando live server` em 120 s — spawn duplicado do religar.
    ViteDuplicado(i64),
    /// `hot ÓRFÃO removido` na janela e a anomalia segue — limpeza não bastou.
    HotOrfao,
    /// Anomalia começando ≤150 s após o wake — churn do túnel, auto-resolve.
    LoopPosWake(i64),
    /// Nada conhecido casa. Detalhe = estatística da janela pra leitura humana
    /// (base do dossiê forense, fatia futura).
    Desconhecida(String),
}

impl Causa {
    /// Rótulo curto — o mesmo que indexa a WHITELIST e o estado em settings.
    pub fn rotulo(&self) -> &'static str {
        match self {
            Causa::ViteDuplicado(_) => "vite-duplicado",
            Causa::HotOrfao => "hot-orfao",
            Causa::LoopPosWake(_) => "loop-pos-wake",
            Causa::Desconhecida(_) => "desconhecida",
        }
    }

    /// Prova/detalhe que vai colado no evento — nada de causa sem evidência.
    pub fn detalhe(&self) -> String {
        match self {
            Causa::ViteDuplicado(n) => format!(
                "{n} disparos de live server em 120s — o extra nasce na 5174 \
                 fora do roteamento"
            ),
            Causa::HotOrfao => "hot órfão removido na janela e o tráfego segue anômalo — \
                 limpeza não bastou"
                .to_owned(),
            Causa::LoopPosWake(s) => format!(
                "último wake há {s}s — churn de reconexão do túnel pós-wake, \
                 auto-resolve em ~1 min (NÃO remediado)"
            ),
            Causa::Desconhecida(stats) => {
                format!("padrão não conhecido — {stats}")
            }
        }
    }

    /// Elegível a auto-remediação.
    pub fn remediable(&self) -> bool {
        WHITELIST.contains(&self.rotulo())
    }
}

/// Classifica a causa da anomalia ATUAL de um projeto, olhando os eventos
/// `wake`/`access` da janela. Chamado do [`crate::vigia::ciclo`] junto de cada
/// alerta de ws/martelada. Puro SQLite — sem engine.
pub fn classificar(st: &State, projeto: &str, agora: i64) -> Causa {
    // Duplo spawn: 2+ disparos de live server em 120 s prova a corrida do
    // religar — checado ANTES do pós-wake porque os dois casos coexistem
    // (o spawn duplicado acontece NO wake) e o duplicado é o remediable.
    let disparos: i64 = st
        .with(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM events \
                 WHERE projeto = ?1 AND scope = 'wake' \
                   AND message LIKE '%disparando live server%' \
                   AND created_at >= datetime('now','-120 seconds')",
                [projeto],
                |r| r.get(0),
            )
        })
        .unwrap_or(0);
    if disparos >= 2 {
        return Causa::ViteDuplicado(disparos);
    }

    // Pós-wake: qualquer evento `wake` do projeto muito recente, EXCETO o
    // "hot ÓRFÃO removido" — o órfão nasce em TODA religação que acha hot
    // morto do sono anterior (limpeza rotineira do wake) e não é sinal de
    // ciclo de vida; contá-lo como wake faria todo hot órfão mascarar de
    // loop-pós-wake (apanhado pelo teste). O delta é computado em SQL
    // (relógio da VM) — o `agora` do ciclo e o created_at compartilham o
    // mesmo UTC do SQLite.
    let segs_desde_wake: Option<i64> = st
        .with(|c| {
            c.query_row(
                "SELECT CAST(strftime('%s','now') AS INTEGER) \
                       - CAST(strftime('%s', MAX(created_at)) AS INTEGER) \
                 FROM events WHERE projeto = ?1 AND scope = 'wake' \
                   AND message NOT LIKE '%hot ÓRFÃO removido%'",
                [projeto],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    if let Some(s) = segs_desde_wake
        && (0..=JANELA_POS_WAKE_SECS).contains(&s)
    {
        return Causa::LoopPosWake(s);
    }

    // Hot órfão removido na janela do incidente.
    let orfao: bool = st
        .with(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM events \
                 WHERE projeto = ?1 AND scope = 'wake' \
                   AND message LIKE '%hot ÓRFÃO removido%' \
                   AND created_at >= datetime('now','-240 seconds'))",
                [projeto],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n == 1)
        })
        .unwrap_or(false);
    if orfao {
        return Causa::HotOrfao;
    }

    Causa::Desconhecida(estatistica_janela(st, projeto, agora))
}

/// Estatística da janela para causa desconhecida — o mínimo pra uma sessão
/// futura (ou o dossiê da fatia 3) abrir o caso sem caçar do zero.
fn estatistica_janela(st: &State, projeto: &str, _agora: i64) -> String {
    let janela = |sql: &str| -> i64 {
        st.with(|c| c.query_row(sql, [projeto], |r| r.get(0)))
            .unwrap_or(0)
    };
    let docs = janela(
        "SELECT COUNT(*) FROM events \
         WHERE projeto = ?1 AND scope = 'access' AND st = 200 \
           AND created_at >= datetime('now','-180 seconds') \
           AND message NOT LIKE '%/@vite%' AND message NOT LIKE '%/livewire%'",
    );
    let ws = janela(
        "SELECT COUNT(*) FROM events \
         WHERE projeto = ?1 AND scope = 'access' AND st = 101 \
           AND created_at >= datetime('now','-180 seconds')",
    );
    format!("{docs} docs e {ws} upgrades ws em 3 min")
}

/// Projeto dono da anomalia: o `projeto` mais batido pelo IP na janela de 3
/// min. Fonte única é a COLUNA que o router já estampa em cada access (events
/// v8) — a tabela `project_hosts` só guarda hosts custom de `[domains]`; o
/// host derivado (`{projeto}-d.…`) nunca entra lá, e consultá-la aqui fez o
/// classificador desistir em silêncio para todo projeto sem override (prova:
/// zero `vigia-causa` em 7 dias com o engenho deployado — 23/11). Access do
/// painel/host sem projeto vem com a coluna vazia e sai no filtro.
fn projeto_dominante_do_ip(st: &State, ip: &str) -> Option<String> {
    st.with(|c| {
        c.query_row(
            "SELECT projeto FROM events \
             WHERE scope = 'access' AND ip = ?1 AND projeto != '' \
               AND created_at >= datetime('now','-180 seconds') \
             GROUP BY projeto ORDER BY COUNT(*) DESC LIMIT 1",
            [ip],
            |r| r.get(0),
        )
        .optional()
    })
    .ok()
    .flatten()
}

/// Classifica e deixa o rastro: evento `vigia-causa` com a prova colada e,
/// para causa remediable, o estado `vigia_causa|{projeto}` que o [`auto_fix`]
/// consome. Chamado do ciclo junto do alerta (mesmo cooldown — sem evento
/// duplicado por tempestade).
pub fn diagnosticar(st: &State, ip: &str, agora: i64) {
    let Some(projeto) = projeto_dominante_do_ip(st, ip) else {
        return;
    };
    let causa = classificar(st, &projeto, agora);
    crate::events::event_com_ip(
        st,
        "info",
        "vigia-causa",
        &format!(
            "vigia-causa: {projeto}: causa {} — {}",
            causa.rotulo(),
            causa.detalhe()
        ),
        ip,
    );
    if causa.remediable() {
        registrar_causa(st, &projeto, causa.rotulo(), agora);
    }
}

/// Grava a causa remediable do projeto — mantendo o PRIMEIRO visto quando a
/// causa é a mesma (o auto-fix mede persistência desde o primeiro sinal).
pub fn registrar_causa(st: &State, projeto: &str, rotulo: &str, agora: i64) {
    let chave = format!("{CHAVE_CAUSA}{projeto}");
    let atual: Option<String> = st
        .with(|c| {
            c.query_row("SELECT v FROM settings WHERE k = ?1", [&chave], |r| {
                r.get(0)
            })
            .optional()
        })
        .ok()
        .flatten();
    if let Some(v) = atual
        && v.split('|').next() == Some(rotulo)
    {
        return; // mesma causa: o primeiro_visto original permanece
    }
    let valor = format!("{rotulo}|{agora}");
    let _ = st.with(|c| {
        c.execute(
            "INSERT INTO settings(k, v) VALUES (?1, ?2) \
             ON CONFLICT(k) DO UPDATE SET v = ?2",
            rusqlite::params![chave, valor],
        )
    });
}

/// Porta de entrada do auto-fix por projeto — PURA, para teste. Whitelist +
/// toggle ligado + anomalia ainda ativa + persistência ≥ [`AUTO_FIX_MIN_SECS`].
pub fn deve_remediar(
    rotulo: &str,
    primeiro_visto: i64,
    agora: i64,
    habilitado: bool,
    ainda_ativa: bool,
) -> bool {
    habilitado
        && ainda_ativa
        && WHITELIST.contains(&rotulo)
        && agora - primeiro_visto >= AUTO_FIX_MIN_SECS
}

/// `vigia_auto_fix|{projeto}` = "off" desliga; ausente/qualquer outro = ligado.
pub fn auto_fix_habilitado(st: &State, projeto: &str) -> bool {
    st.with(|c| {
        c.query_row(
            "SELECT v FROM settings WHERE k = ?1",
            [format!("{CHAVE_AUTO_FIX}{projeto}")],
            |r| r.get::<_, String>(0),
        )
        .optional()
    })
    .ok()
    .flatten()
        != Some("off".to_owned())
}

/// Anomalia do projeto ainda ativa: alerta `anomalia` nos últimos
/// [`AINDA_ATIVA_SECS`]s.
fn anomalia_ativa(st: &State, projeto: &str) -> bool {
    st.with(|c| {
        c.query_row(
            "SELECT EXISTS(SELECT 1 FROM events \
             WHERE projeto = ?1 AND scope = 'anomalia' \
               AND created_at >= datetime('now', ?2))",
            rusqlite::params![projeto, format!("-{AINDA_ATIVA_SECS} seconds")],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n == 1)
    })
    .unwrap_or(false)
}

/// Fatia 2: um passe do auto-remediador (chamado do sampler, depois do ciclo
/// do vigia). Para cada projeto com causa remediable registrada persistindo
/// há [`AUTO_FIX_MIN_SECS`]s e anomalia ainda ativa: reinicia o live do
/// projeto (mata todo `vite` do container e sobe UM — [`crate::compose::reiniciar_live`]),
/// grava evento com a ação e limpa o estado. Falha de remediação: warn com a
/// causa real e o relógio de persistência RECOMEÇA (retry em 5 min, nunca em
/// ciclo contínuo). Erro de um projeto não derruba os outros.
pub async fn auto_fix(st: &State, app: &crate::AppState, docker: &bollard::Docker) {
    let agora = match st.with(|c| {
        c.query_row("SELECT CAST(strftime('%s','now') AS INTEGER)", [], |r| {
            r.get(0)
        })
    }) {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("vigia-causa: sem relógio do estado: {e}");
            return;
        }
    };
    let pendentes: Vec<(String, String, i64)> = st
        .with(|c| {
            let mut q = c.prepare("SELECT k, v FROM settings WHERE k LIKE ?1")?;
            let prefixo = format!("{CHAVE_CAUSA}%");
            let rows = q.query_map([&prefixo], |r| {
                let chave: String = r.get(0)?;
                let v: String = r.get(1)?;
                let projeto = chave.strip_prefix(CHAVE_CAUSA).unwrap_or("").to_owned();
                Ok((projeto, v))
            })?;
            let lista: Vec<(String, String)> = rows.collect::<Result<Vec<_>, _>>()?;
            Ok(lista
                .into_iter()
                .filter_map(|(projeto, v)| {
                    let mut partes = v.split('|');
                    let rotulo = partes.next()?.to_owned();
                    let visto: i64 = partes.next()?.parse().ok()?;
                    Some((projeto, rotulo, visto))
                })
                .collect())
        })
        .unwrap_or_default();

    for (projeto, rotulo, primeiro_visto) in pendentes {
        let habilitado = auto_fix_habilitado(st, &projeto);
        let ativa = anomalia_ativa(st, &projeto);
        if !deve_remediar(&rotulo, primeiro_visto, agora, habilitado, ativa) {
            continue;
        }
        tracing::info!(projeto = %projeto, causa = %rotulo, "vigia-causa: aplicando auto-remediação");
        let resultado =
            crate::compose::reiniciar_live(st, app, docker, &projeto, "vigia-causa").await;
        match resultado {
            Ok(()) => {
                crate::events::event(
                    st,
                    "info",
                    "vigia-causa",
                    &format!(
                        "vigia-causa: auto-remediação aplicada: live de {projeto} \
                         reiniciado (causa {rotulo}, persistindo {}s)",
                        agora - primeiro_visto
                    ),
                );
                limpar_causa(st, &projeto);
            }
            Err(e) => {
                crate::events::event(
                    st,
                    "warn",
                    "vigia-causa",
                    &format!(
                        "vigia-causa: auto-remediação de {projeto} falhou \
                         (causa {rotulo}): {e} — janela de 5 min recomeça"
                    ),
                );
                registrar_causa(st, &projeto, &rotulo, agora);
            }
        }
    }
}

/// Limpa o estado de causa após remediação aplicada.
pub fn limpar_causa(st: &State, projeto: &str) {
    let _ = st.with(|c| {
        c.execute(
            "DELETE FROM settings WHERE k = ?1",
            [format!("{CHAVE_CAUSA}{projeto}")],
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppState;
    use flux_common::config::GlobalConfig;
    use std::sync::Arc;

    fn app() -> Arc<AppState> {
        Arc::new(AppState::new(
            State::in_memory().unwrap(),
            &GlobalConfig::default(),
            None,
        ))
    }

    fn state(app: &Arc<AppState>) -> &State {
        &app.state
    }

    /// Evento com a coluna `projeto` estampada — o classificador filtra por
    /// ela, e os eventos reais do religar carregam o projeto (v8).
    fn evento(st: &State, escopo: &str, msg: &str, ha: &str) {
        st.with(|c| {
            c.execute(
                "INSERT INTO events(level, scope, message, projeto, created_at) \
                 VALUES ('info', ?1, ?2, 'loja', datetime('now', ?3))",
                rusqlite::params![escopo, msg, ha],
            )
        })
        .unwrap();
    }

    fn projeto_com_host(a: &Arc<AppState>) {
        a.state
            .register_project("loja", "framework = \"node\"\n", "h")
            .unwrap();
        a.state
            .set_project_hosts("loja", &[("loja-d.bitello.xyz".into(), true)])
            .unwrap();
    }

    fn access(st: &State, ip: &str, host: &str, ha: &str) {
        st.with(|c| {
            c.execute(
                "INSERT INTO events(level, scope, message, ip, st, projeto, created_at) \
                 VALUES ('info', 'access', ?1, ?2, 200, 'loja', datetime('now', ?3))",
                rusqlite::params![format!("GET /x 200 10ms host={host} ip={ip}"), ip, ha],
            )
        })
        .unwrap();
    }

    #[test]
    fn duplo_spawn_na_janela_classifica_vite_duplicado() {
        let a = app();
        projeto_com_host(&a);
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: disparando live server de dev (app): npm run dev",
            "-30 seconds",
        );
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: disparando live server de dev (app): npm run dev",
            "-29 seconds",
        );
        let causa = classificar(state(&a), "loja", 0);
        assert_eq!(causa, Causa::ViteDuplicado(2));
        assert!(causa.remediable(), "duplo spawn é remediable");
    }

    #[test]
    fn wake_recente_sem_duplicado_classifica_loop_pos_wake() {
        let a = app();
        projeto_com_host(&a);
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: live server iniciado (npm run dev)",
            "-45 seconds",
        );
        let causa = classificar(state(&a), "loja", 0);
        assert!(
            matches!(causa, Causa::LoopPosWake(s) if (40..=50).contains(&s)),
            "pós-wake com delta do relógio: {causa:?}"
        );
        assert!(!causa.remediable(), "pós-wake NUNCA é remediable");
    }

    #[test]
    fn hot_orfao_na_janela_classifica_hot_orfao() {
        let a = app();
        projeto_com_host(&a);
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: hot ÓRFÃO removido — dev server morto sem a porta 5173",
            "-60 seconds",
        );
        let causa = classificar(state(&a), "loja", 0);
        assert_eq!(causa, Causa::HotOrfao);
        assert!(causa.remediable());
    }

    #[test]
    fn sem_sinal_conhecido_classifica_desconhecida_com_estatistica() {
        let a = app();
        projeto_com_host(&a);
        for _ in 0..7 {
            access(
                state(&a),
                "203.0.113.5",
                "loja-d.bitello.xyz",
                "-30 seconds",
            );
        }
        let causa = classificar(state(&a), "loja", 0);
        match &causa {
            Causa::Desconhecida(stats) => {
                assert!(stats.contains("7 docs"), "stats na causa: {stats}");
            }
            outro => panic!("esperava desconhecida, veio {outro:?}"),
        }
        assert!(!causa.remediable());
    }

    #[test]
    fn diagnosticar_emite_evento_e_registra_causa_remediable() {
        let a = app();
        projeto_com_host(&a);
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: disparando live server de dev (app): npm run dev",
            "-20 seconds",
        );
        evento(
            state(&a),
            "wake",
            "flux-loja-dev: disparando live server de dev (app): npm run dev",
            "-20 seconds",
        );
        access(
            state(&a),
            "203.0.113.5",
            "loja-d.bitello.xyz",
            "-20 seconds",
        );
        diagnosticar(state(&a), "203.0.113.5", 1_000);
        let diag: String = state(&a)
            .with(|c| {
                c.query_row(
                    "SELECT message FROM events WHERE scope='vigia-causa' LIMIT 1",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert!(
            diag.contains("loja") && diag.contains("vite-duplicado"),
            "evento com projeto e causa: {diag}"
        );
        // Estado consumível pelo auto-fix, com o primeiro_visto colado.
        let v: String = state(&a)
            .with(|c| {
                c.query_row(
                    "SELECT v FROM settings WHERE k = 'vigia_causa|loja'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(v, "vite-duplicado|1000");
        // Mesma causa de novo NÃO sobrescreve o primeiro_visto.
        diagnosticar(state(&a), "203.0.113.5", 1_500);
        let v: String = state(&a)
            .with(|c| {
                c.query_row(
                    "SELECT v FROM settings WHERE k = 'vigia_causa|loja'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(v, "vite-duplicado|1000", "primeiro visto preservado");
    }

    #[test]
    fn ip_de_painel_sem_projeto_nao_classifica_nada() {
        let a = app();
        projeto_com_host(&a);
        // Access do painel: a coluna `projeto` vem VAZIA (o router não
        // resolveu host sem projeto) — é ela que o classificador consulta.
        state(&a)
            .with(|c| {
                c.execute(
                    "INSERT INTO events(level, scope, message, ip, st, projeto, created_at) \
                     VALUES ('info', 'access', ?1, ?2, 200, '', datetime('now', ?3))",
                    rusqlite::params![
                        "GET / 200 10ms host=flux.bitello.xyz ip=203.0.113.5",
                        "203.0.113.5",
                        "-20 seconds"
                    ],
                )
            })
            .unwrap();
        diagnosticar(state(&a), "203.0.113.5", 1_000);
        let n: i64 = state(&a)
            .with(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM events WHERE scope='vigia-causa'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(n, 0, "access sem projeto na coluna não gera diagnóstico");
    }

    #[test]
    fn gate_do_auto_fix_exige_whitelist_toggle_persistencia_e_atividade() {
        // Fora da whitelist: nunca.
        assert!(!deve_remediar("loop-pos-wake", 0, 400, true, true));
        assert!(!deve_remediar("desconhecida", 0, 400, true, true));
        // Whitelist mas sem persistência mínima.
        assert!(!deve_remediar(
            "vite-duplicado",
            0,
            AUTO_FIX_MIN_SECS - 1,
            true,
            true
        ));
        // Whitelist com persistência: remedia.
        assert!(deve_remediar(
            "vite-duplicado",
            0,
            AUTO_FIX_MIN_SECS,
            true,
            true
        ));
        assert!(deve_remediar(
            "hot-orfao",
            0,
            AUTO_FIX_MIN_SECS + 1,
            true,
            true
        ));
        // Toggle desligado ou anomalia já resolvida: não remedia.
        assert!(!deve_remediar(
            "vite-duplicado",
            0,
            AUTO_FIX_MIN_SECS,
            false,
            true
        ));
        assert!(!deve_remediar(
            "vite-duplicado",
            0,
            AUTO_FIX_MIN_SECS,
            true,
            false
        ));
    }

    #[test]
    fn toggle_de_auto_fix_ausente_liga_e_off_desliga() {
        let a = app();
        assert!(
            auto_fix_habilitado(state(&a), "loja"),
            "sem chave = habilitado (padrão)"
        );
        state(&a)
            .with(|c| {
                c.execute(
                    "INSERT INTO settings(k, v) VALUES ('vigia_auto_fix|loja', 'off')",
                    [],
                )
            })
            .unwrap();
        assert!(!auto_fix_habilitado(state(&a), "loja"));
    }

    #[test]
    fn limpar_causa_remove_o_estado() {
        let a = app();
        registrar_causa(state(&a), "loja", "hot-orfao", 10);
        limpar_causa(state(&a), "loja");
        let n: i64 = state(&a)
            .with(|c| {
                c.query_row(
                    "SELECT COUNT(*) FROM settings WHERE k = 'vigia_causa|loja'",
                    [],
                    |r| r.get(0),
                )
            })
            .unwrap();
        assert_eq!(n, 0);
    }
}
