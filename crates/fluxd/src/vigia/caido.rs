//! Vigia de container caído (30/12 — incidente do rádio do djm): com o
//! projeto ACORDADO, um service que morre ficava no chão até alguém religar.
//! `restart: "no"` é forçado em dev (o sono controla o ciclo, 04) e a
//! confirmação pós-wake só olha a janela de 90 s depois de um wake. Num dia
//! o liquidsoap caiu duas vezes (exceção no encode da saída HLS) e o rádio
//! ficou mudo ~20 min em cada.
//!
//! Regra ESTREITA — a pedido do Gabriel ("religar sem saber o motivo é
//! perigoso"). Só religa o container que:
//! 1. terminou com código de CRASH — nem 0, nem 143, nem 137: parada limpa é
//!    gente ou o próprio sono parando, e não se religa (137, o SIGKILL de um
//!    OOM ou duma parada forçada, é avisado uma vez por queda — o resto passa
//!    em silêncio);
//! 2. tinha rodado pelo menos [`VIDA_MINIMA_SECS`] — o que nasce e morre em
//!    segundos é tarefa, não service, e tarefa que falhou não se reexecuta às
//!    cegas (no Flux, migrate e seed nem são container: rodam por exec no app);
//! 3. caiu há menos de [`JANELA_QUEDA_SECS`] — resto velho não é queda;
//! 4. ainda não bateu [`TETO_RELIGAMENTOS`] religamentos em
//!    [`JANELA_TETO_SECS`] — contados na própria tabela de eventos, então o
//!    teto sobrevive a restart do fluxd.
//!
//! No teto PARA e registra `error` (uma vez por janela): a frequência é o
//! sinal de que a causa precisa de olho, e religar em laço esconderia isso.
//! Roda no sweep do sono, DEPOIS da decisão de sono do projeto — nunca
//! religa o que o sono acabou de parar, e nunca toca projeto dormindo.

use bollard::Docker;
use bollard::models::{ContainerInspectResponse, ContainerSummaryStateEnum};
use flux_common::protocol::Env;
use rusqlite::params;

use crate::events;
use crate::state::State;

/// Escopo dos eventos deste vigia (o painel lista os escopos distintos).
pub const ESCOPO: &str = "vigia-caido";

/// Service de longa duração é o que passa disso; o que morre em segundos é
/// tarefa (init, build) e não se reexecuta às cegas. Curto DE PROPÓSITO: o
/// sono de dev para o container e o wake o religa, e cada religação zera o
/// relógio dele — a queda do rádio acontece nos primeiros minutos de uso
/// (são as transições da saída), então janela de minutos deixaria escapar a
/// queda típica. Crash curto e repetido não vira laço de religamento: o teto
/// segue valendo.
pub(crate) const VIDA_MINIMA_SECS: i64 = 30;

/// Caiu há mais que isso: já não é queda recente.
pub(crate) const JANELA_QUEDA_SECS: i64 = 600;

/// Teto de religamentos por container dentro da janela.
pub(crate) const TETO_RELIGAMENTOS: i64 = 3;

/// Janela do teto.
pub(crate) const JANELA_TETO_SECS: i64 = 1800;

/// Os limiares como dado — produção usa [`Regras::default`]; o teste de
/// engine usa segundos (não espera 30 s por um dummy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Regras {
    pub vida_minima: i64,
    pub janela_queda: i64,
    pub teto: i64,
    pub janela_teto: i64,
}

impl Default for Regras {
    fn default() -> Self {
        Self {
            vida_minima: VIDA_MINIMA_SECS,
            janela_queda: JANELA_QUEDA_SECS,
            teto: TETO_RELIGAMENTOS,
            janela_teto: JANELA_TETO_SECS,
        }
    }
}

/// Um container como o vigia vê — montado do inspect, testável sem engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Vista {
    pub id: String,
    pub service: String,
    pub running: bool,
    pub exit_code: Option<i64>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

/// Código de crash: tudo que não é parada que gente ou o sono fariam.
/// 0 = saiu tratando o sinal (ou de propósito); 143 = morto pelo SIGTERM de
/// um `docker stop`; 137 = SIGKILL — não dá para distinguir `docker stop` em
/// container que ignora SIGTERM de OOM, então NÃO religa: só avisa
/// ([`sigkill_recente`]). 2, 255, 139… são queda do próprio processo.
pub(crate) fn codigo_de_crash(exit: i64) -> bool {
    !matches!(exit, 0 | 137 | 143)
}

/// "2026-12-30T21:05:46.168989283Z" → epoch UTC. Só os 19 primeiros
/// caracteres importam: fim de vida em segundos basta. O zero do Docker
/// (`0001-01-01T00:00:00Z`, container que nunca rodou) é `None`.
pub(crate) fn epoch_de_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let num = |de: usize, ate: usize| s.get(de..ate).and_then(|t| t.parse::<i64>().ok());
    let (ano, mes, dia) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (hora, min, seg) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1970..=9999).contains(&ano) || !(1..=12).contains(&mes) || !(1..=31).contains(&dia) {
        return None;
    }
    // Dias desde 1970-01-01 no calendário civil (Hinnant, `days_from_civil`).
    let y = if mes <= 2 { ano - 1 } else { ano };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mes > 2 { mes - 3 } else { mes + 9 }) + 2) / 5 + dia - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let dias = era * 146097 + doe - 719468;

    Some(dias * 86400 + hora * 3600 + min * 60 + seg)
}

/// A decisão pura: este container CAIU (em oposição a: ainda roda, parou
/// limpo, é tarefa, é resto velho, ou o inspect não diz o bastante)?
pub(crate) fn caiu(v: &Vista, agora: i64, regras: &Regras) -> bool {
    if v.running {
        return false;
    }
    let (Some(exit), Some(inicio), Some(fim)) = (v.exit_code, v.started_at, v.finished_at) else {
        return false;
    };

    codigo_de_crash(exit)
        && fim - inicio >= regras.vida_minima
        && fim <= agora
        && agora - fim <= regras.janela_queda
}

/// Morte por SIGKILL dum service de longa duração (mesma vida mínima e a
/// mesma janela de "queda recente" de [`caiu`]): OOM, `docker kill`, ou
/// `docker stop` em container que ignora SIGTERM. Ambíguo → não religa; mas
/// não passa em silêncio — é o caso do motor do rádio morto por memória.
pub(crate) fn sigkill_recente(v: &Vista, agora: i64, regras: &Regras) -> bool {
    if v.running || v.exit_code != Some(137) {
        return false;
    }
    let (Some(inicio), Some(fim)) = (v.started_at, v.finished_at) else {
        return false;
    };
    fim - inicio >= regras.vida_minima && fim <= agora && agora - fim <= regras.janela_queda
}

/// Do inspect do engine para a [`Vista`]. Sem id ou sem estado não há o que
/// decidir.
pub(crate) fn vista_de(insp: &ContainerInspectResponse) -> Option<Vista> {
    let id = insp.id.clone()?;
    let st = insp.state.as_ref()?;
    let service = insp
        .config
        .as_ref()
        .and_then(|c| c.labels.as_ref())
        .and_then(|l| l.get("com.docker.compose.service"))
        .cloned()
        .or_else(|| insp.name.clone())
        .unwrap_or_default();

    Some(Vista {
        id,
        service,
        running: st.running.unwrap_or(false),
        exit_code: st.exit_code,
        started_at: st.started_at.as_deref().and_then(epoch_de_rfc3339),
        finished_at: st.finished_at.as_deref().and_then(epoch_de_rfc3339),
    })
}

/// Quantos eventos deste vigia mencionam o container (pelo id curto, que vai
/// na mensagem) E o trecho, dentro da janela. É o estado do teto e dos
/// avisos — fica na tabela de eventos, então sobrevive a restart do fluxd.
fn eventos_com(
    st: &State,
    id_curto: &str,
    janela: i64,
    trecho: &str,
) -> Result<i64, crate::state::StateError> {
    st.with(|c| {
        c.query_row(
            "SELECT count(*) FROM events \
             WHERE scope = ?1 AND created_at >= datetime('now', ?2) \
               AND message LIKE ?3 AND message LIKE ?4",
            params![
                ESCOPO,
                format!("-{janela} seconds"),
                format!("%{id_curto}%"),
                format!("%{trecho}%")
            ],
            |r| r.get(0),
        )
    })
}

/// Quantos religamentos deste container dentro da janela do teto. Só os
/// eventos "religou" contam.
fn religamentos_na_janela(
    st: &State,
    id_curto: &str,
    janela: i64,
) -> Result<i64, crate::state::StateError> {
    eventos_com(st, id_curto, janela, "religou")
}

/// O aviso de teto deste container já foi dado dentro da janela? (Um por
/// janela — não vira spam a cada sweep enquanto o container segue caído.)
fn teto_ja_avisa_do(
    st: &State,
    id_curto: &str,
    janela: i64,
) -> Result<bool, crate::state::StateError> {
    eventos_com(st, id_curto, janela, "parou de religar").map(|n| n > 0)
}

/// O aviso da morte por SIGKILL — uma vez por queda, contado na própria
/// tabela de eventos (como o teto). O trecho "não religa" não aparece em
/// nenhum outro evento deste vigia.
fn avisa_sigkill(st: &State, id_curto: &str, rotulo: &str, v: &Vista, regras: &Regras) {
    let Ok(n) = eventos_com(st, id_curto, regras.janela_queda, "não religa") else {
        tracing::warn!(
            "vigia-caído {rotulo}: contagem do aviso de SIGKILL falhou — não repete às cegas"
        );
        return;
    };
    if n > 0 {
        return;
    }
    let minutos = (v.finished_at.unwrap_or(0) - v.started_at.unwrap_or(0)) / 60;
    events::event(
        st,
        "warn",
        ESCOPO,
        &format!(
            "{rotulo} terminou com 137 (SIGKILL: OOM, docker kill ou docker stop em quem ignora SIGTERM) \
             depois de {minutos} min de pé — o vigia não religa: não dá para distinguir queda de parada deliberada"
        ),
    );
}

/// Um ciclo para UM projeto que segue acordado. Devolve quantos religou.
/// Falha de listagem ou de contagem NÃO religa nada (fail-closed) e fica no
/// log do daemon.
pub(crate) async fn ciclo_com(
    docker: &Docker,
    st: &State,
    name: &str,
    env: Env,
    regras: &Regras,
    agora: i64,
) -> usize {
    let project = crate::docker::compose_project(name, env);
    let lista = match crate::docker::listar_label(docker, Some(&project)).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("vigia-caído {name}/{env}: {e}");
            return 0;
        }
    };

    let mut religados = 0;
    for c in lista {
        if matches!(c.state.as_ref(), Some(ContainerSummaryStateEnum::RUNNING)) {
            continue;
        }
        let Some(id) = c.id.clone() else {
            continue;
        };
        let Ok(insp) = docker.inspect_container(&id, None).await else {
            continue;
        };
        let Some(vista) = vista_de(&insp) else {
            continue;
        };
        let id_curto = vista.id[..12.min(vista.id.len())].to_owned();
        let rotulo = format!("{name}/{env}: {} ({id_curto})", vista.service);

        if !caiu(&vista, agora, regras) {
            if sigkill_recente(&vista, agora, regras) {
                avisa_sigkill(st, &id_curto, &rotulo, &vista, regras);
            }
            continue;
        }
        let (Ok(n), Ok(ja_avisa)) = (
            religamentos_na_janela(st, &id_curto, regras.janela_teto),
            teto_ja_avisa_do(st, &id_curto, regras.janela_teto),
        ) else {
            tracing::warn!(
                "vigia-caído {name}/{env}: contagem de religamentos de {id_curto} falhou — não religa às cegas"
            );
            continue;
        };

        let exit = vista.exit_code.unwrap_or_default();
        let minutos = (vista.finished_at.unwrap_or(0) - vista.started_at.unwrap_or(0)) / 60;

        if n >= regras.teto {
            if !ja_avisa {
                events::event(
                    st,
                    "error",
                    ESCOPO,
                    &format!(
                        "{rotulo} caiu de novo e o vigia parou de religar: {n} religamentos em {} min \
                         (última queda: código {exit}, depois de {minutos} min de pé) — a causa precisa de olho",
                        regras.janela_teto / 60
                    ),
                );
            }
            continue;
        }

        match docker.start_container(&vista.id, None).await {
            Ok(()) => {
                religados += 1;
                events::event(
                    st,
                    "warn",
                    ESCOPO,
                    &format!(
                        "{rotulo} religou: tinha caído com código {exit} depois de {minutos} min de pé — \
                         {} de {} em {} min",
                        n + 1,
                        regras.teto,
                        regras.janela_teto / 60
                    ),
                );
            }
            Err(e) => tracing::warn!("vigia-caído {rotulo}: start falhou: {e}"),
        }
    }
    religados
}

/// O ciclo de produção, com os limiares padrão e a hora do relógio.
pub(crate) async fn ciclo(docker: &Docker, st: &State, name: &str, env: Env) -> usize {
    ciclo_com(
        docker,
        st,
        name,
        env,
        &Regras::default(),
        crate::sleep::now_epoch(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vista(running: bool, exit: i64, inicio: i64, fim: i64) -> Vista {
        Vista {
            id: "abc123def456789".to_owned(),
            service: "liquidsoap".to_owned(),
            running,
            exit_code: Some(exit),
            started_at: Some(inicio),
            finished_at: Some(fim),
        }
    }

    /// 30/12/2026 21:05:46 UTC — conferido com `strtotime` do PHP.
    const T0: i64 = 1_798_664_746;

    #[test]
    fn parada_que_gente_ou_o_sono_fariam_nao_e_crash() {
        assert!(!codigo_de_crash(0), "saiu tratando o sinal");
        assert!(!codigo_de_crash(143), "SIGTERM de um docker stop");
        assert!(
            !codigo_de_crash(137),
            "SIGKILL: docker stop em quem ignora SIGTERM, ou OOM — ambíguo, não religa"
        );
        for codigo in [2, 1, 126, 127, 134, 139, 255] {
            assert!(codigo_de_crash(codigo), "{codigo} é queda");
        }
    }

    #[test]
    fn sigkill_de_service_recente_e_aviso_nao_religamento() {
        let r = Regras::default();
        // 137 há pouco, num service de longa duração: é o caso do aviso.
        assert!(sigkill_recente(
            &vista(false, 137, T0 - 900, T0 - 30),
            T0,
            &r
        ));
        // Velho, tarefa curta, outro código, ainda rodando ou sem fim: nada.
        assert!(!sigkill_recente(
            &vista(false, 137, T0 - 900, T0 - 601),
            T0,
            &r
        ));
        assert!(!sigkill_recente(
            &vista(false, 137, T0 - 10, T0 - 2),
            T0,
            &r
        ));
        assert!(!sigkill_recente(
            &vista(false, 143, T0 - 900, T0 - 30),
            T0,
            &r
        ));
        assert!(!sigkill_recente(
            &vista(true, 137, T0 - 900, T0 - 30),
            T0,
            &r
        ));
        assert!(!sigkill_recente(
            &Vista {
                finished_at: None,
                ..vista(false, 137, T0 - 900, T0 - 30)
            },
            T0,
            &r
        ));
    }

    #[test]
    fn aviso_de_sigkill_eh_unico_por_queda() {
        let st = State::in_memory().unwrap();
        let v = vista(false, 137, T0 - 900, T0 - 30);
        let (id, rotulo) = ("abc123def456", "djm/dev: liquidsoap (abc123def456)");
        avisa_sigkill(&st, id, rotulo, &v, &Regras::default());
        avisa_sigkill(&st, id, rotulo, &v, &Regras::default());
        assert_eq!(eventos(&st, "não religa"), 1, "1º avisa, 2º cala");
        assert_eq!(
            eventos(&st, "religou"),
            0,
            "aviso não conta como religamento"
        );
        // Outro container tem o seu próprio aviso.
        avisa_sigkill(
            &st,
            "zzz999zzz999",
            "djm/dev: worker (zzz999zzz999)",
            &v,
            &Regras::default(),
        );
        assert_eq!(eventos(&st, "não religa"), 2);
    }

    #[test]
    fn rfc3339_do_docker_vira_epoch() {
        assert_eq!(epoch_de_rfc3339("2026-12-30T21:05:46.168989283Z"), Some(T0));
        assert_eq!(epoch_de_rfc3339("2026-12-30 21:05:46"), Some(T0));
        assert_eq!(epoch_de_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            epoch_de_rfc3339("2026-12-31T23:59:59Z"),
            Some(T0 + 26 * 3600 + 54 * 60 + 13)
        );
        // O zero do Docker (nunca rodou) e lixo não viram data.
        assert_eq!(epoch_de_rfc3339("0001-01-01T00:00:00Z"), None);
        assert_eq!(epoch_de_rfc3339("ontem"), None);
        assert_eq!(epoch_de_rfc3339("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn so_crash_recente_de_service_de_pe_ha_tempo_e_queda() {
        let r = Regras {
            vida_minima: 300,
            janela_queda: 600,
            teto: 3,
            janela_teto: 1800,
        };
        // O caso do dia: liquidsoap de pé há 15 min, morto há 30 s com código 2.
        assert!(caiu(&vista(false, 2, T0 - 900, T0 - 30), T0, &r));
        // Ainda roda.
        assert!(!caiu(&vista(true, 0, T0 - 900, T0), T0, &r));
        // Parada limpa: o sono ou gente parou — não religa.
        assert!(!caiu(&vista(false, 0, T0 - 900, T0 - 30), T0, &r));
        assert!(!caiu(&vista(false, 143, T0 - 900, T0 - 30), T0, &r));
        assert!(
            !caiu(&vista(false, 137, T0 - 900, T0 - 30), T0, &r),
            "SIGKILL é ambíguo"
        );
        // Tarefa do up: nasceu e morreu em segundos, mesmo com código de crash.
        assert!(!caiu(&vista(false, 1, T0 - 40, T0 - 35), T0, &r));
        // Resto velho: caiu além da janela.
        assert!(!caiu(&vista(false, 2, T0 - 5000, T0 - 700), T0, &r));
        // Sem os dados do inspect.
        assert!(!caiu(
            &Vista {
                exit_code: None,
                finished_at: None,
                ..vista(false, 2, T0 - 900, T0 - 30)
            },
            T0,
            &r
        ));
    }

    #[test]
    fn queda_logo_depois_do_acordar_e_queda() {
        // O caso real: o sono parou o liquidsoap, o wake o religou e 3 min
        // depois ele caiu (código 2) no primeiro radio.stop da sessão. Com
        // vida mínima de minutos a regra deixaria escapar exatamente esta queda.
        let r = Regras::default();
        assert!(caiu(&vista(false, 2, T0 - 180, T0 - 30), T0, &r));
        // O que morre em segundos segue fora: é tarefa, ou crash curto.
        assert!(!caiu(&vista(false, 2, T0 - 12, T0 - 8), T0, &r));
    }

    #[test]
    fn contagem_e_aviso_de_teto_lem_o_estado() {
        let st = State::in_memory().unwrap();
        events::event(
            &st,
            "warn",
            ESCOPO,
            "djm/dev: liquidsoap (abc123def456) religou: tinha caído — 1 de 3 em 30 min",
        );
        events::event(
            &st,
            "warn",
            ESCOPO,
            "djm/dev: worker (zzz999zzz999) religou: tinha caído — 1 de 3 em 30 min",
        );
        events::event(
            &st,
            "error",
            ESCOPO,
            "djm/dev: liquidsoap (abc123def456) caiu de novo e o vigia parou de religar",
        );
        // Religamento de antes da janela (1 h atrás): não conta pro teto.
        st.with(|c| {
            c.execute(
                "INSERT INTO events(level, scope, message, ip, host, projeto, env, st, created_at) \
                 VALUES ('warn', ?1, ?2, '', '', '', '', NULL, datetime('now', '-3600 seconds'))",
                params![ESCOPO, "djm/dev: worker (zzz999zzz999) religou: antigo"],
            )
        })
        .unwrap();

        assert_eq!(
            religamentos_na_janela(&st, "abc123def456", 1800).unwrap(),
            1
        );
        assert_eq!(
            religamentos_na_janela(&st, "zzz999zzz999", 1800).unwrap(),
            1,
            "o de 1 h atrás ficou fora"
        );
        assert_eq!(
            religamentos_na_janela(&st, "zzz999zzz999", 7200).unwrap(),
            2
        );
        assert_eq!(
            religamentos_na_janela(&st, "naoexiste0000", 1800).unwrap(),
            0
        );
        assert!(teto_ja_avisa_do(&st, "abc123def456", 1800).unwrap());
        assert!(!teto_ja_avisa_do(&st, "zzz999zzz999", 1800).unwrap());
    }

    #[test]
    fn regras_padrao_sao_as_constantes() {
        let r = Regras::default();
        assert_eq!(
            (r.vida_minima, r.janela_queda, r.teto, r.janela_teto),
            (
                VIDA_MINIMA_SECS,
                JANELA_QUEDA_SECS,
                TETO_RELIGAMENTOS,
                JANELA_TETO_SECS
            )
        );
        assert_eq!(r.teto, 3, "o teto combinado com o Gabriel");
    }

    /// O dummy de produção dorme; o vigia precisa de um que MORRA com código
    /// de crash, um que saia limpo no SIGTERM e um que ignore o sinal.
    async fn dummy_comando(
        engine: &bollard::Docker,
        service: &str,
        cmd: &[&str],
    ) -> Result<String, bollard::errors::Error> {
        use bollard::query_parameters::CreateContainerOptionsBuilder;
        let config = bollard::models::ContainerCreateBody {
            image: Some("alpine:3.20".to_owned()),
            cmd: Some(cmd.iter().map(|s| (*s).to_owned()).collect()),
            labels: Some(std::collections::HashMap::from([
                (
                    "com.docker.compose.project".to_owned(),
                    crate::docker::compose_project("queda", Env::Dev),
                ),
                ("com.docker.compose.service".to_owned(), service.to_owned()),
            ])),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::default()
            .name(format!("flux-queda-dev-{service}-1").as_str())
            .build();
        engine
            .create_container(Some(options), config)
            .await
            .map(|r| r.id)
    }

    async fn esta_rodando(engine: &bollard::Docker, id: &str) -> bool {
        engine
            .inspect_container(id, None)
            .await
            .ok()
            .and_then(|c| c.state)
            .is_some_and(|st| st.running.unwrap_or(false))
    }

    async fn espera_sair(engine: &bollard::Docker, id: &str) {
        for _ in 0..40 {
            if !esta_rodando(engine, id).await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        panic!("container {id} não saiu");
    }

    fn eventos(st: &State, trecho: &str) -> i64 {
        st.with(|c| {
            c.query_row(
                "SELECT count(*) FROM events WHERE scope = ?1 AND message LIKE ?2",
                params![ESCOPO, format!("%{trecho}%")],
                |r| r.get(0),
            )
        })
        .unwrap()
    }

    /// Os eventos "religou" até agora — vai na mensagem de asserção para a
    /// falha dizer QUEM foi religado, não só quantos.
    fn religados(st: &State) -> Vec<String> {
        st.with(|c| {
            let mut stmt = c.prepare(
                "SELECT message FROM events WHERE scope = ?1 AND message LIKE '%religou%' ORDER BY id",
            )?;
            let linhas = stmt
                .query_map(params![ESCOPO], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(linhas)
        })
        .unwrap()
    }

    /// GATED (só com `FLUX_DOCKER_URL`): com o projeto acordado, o service
    /// que morre com código de crash volta; tarefa, parada limpa e SIGKILL
    /// não; e no teto para, com UM aviso por janela.
    #[tokio::test(flavor = "multi_thread")]
    async fn engine_vigia_religa_o_caido_e_para_no_teto() {
        if std::env::var("FLUX_DOCKER_URL").is_err() {
            eprintln!("pulado: FLUX_DOCKER_URL não definido — sem engine de Docker");
            return;
        }
        let Some(engine) = crate::docker::DockerSource::connect() else {
            eprintln!("pulado: Docker não conectou mesmo com FLUX_DOCKER_URL");
            return;
        };
        use bollard::query_parameters::RemoveContainerOptionsBuilder;
        let rm = RemoveContainerOptionsBuilder::default().force(true).build();
        let limpos = ["app", "motor", "tarefa", "limpo", "sigkill"];
        for s in limpos {
            let _ = engine
                .remove_container(&format!("flux-queda-dev-{s}-1"), Some(rm.clone()))
                .await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        let app_id = crate::docker::create_dummy_service(&engine, "queda", Env::Dev, "app")
            .await
            .expect("dummy app");
        let motor_id = dummy_comando(&engine, "motor", &["sh", "-c", "sleep 6; exit 2"])
            .await
            .expect("motor");
        let tarefa_id = dummy_comando(&engine, "tarefa", &["sh", "-c", "exit 3"])
            .await
            .expect("tarefa");
        let limpo_id = dummy_comando(
            &engine,
            "limpo",
            &["sh", "-c", "trap 'exit 0' TERM; sleep 3600 & wait"],
        )
        .await
        .expect("limpo");
        let sigkill_id = dummy_comando(&engine, "sigkill", &["sleep", "3600"])
            .await
            .expect("sigkill");

        let st = State::in_memory().unwrap();
        let app = std::sync::Arc::new(crate::AppState::new(
            st,
            &flux_common::config::GlobalConfig::default(),
            Some(engine.clone()),
        ));
        crate::docker::DockerSource::new(engine.clone(), &app.state)
            .wake("queda", Env::Dev)
            .await
            .expect("acordar projeto");

        // O motor morre sozinho em 6 s (código 2); a tarefa na hora (código 3).
        assert!(
            esta_rodando(&engine, &motor_id).await,
            "o wake pôs o motor de pé"
        );
        espera_sair(&engine, &motor_id).await;
        espera_sair(&engine, &tarefa_id).await;
        // Parada limpa (trata o SIGTERM → 0) e SIGKILL (t = 0 → 137).
        engine
            .stop_container(&limpo_id, None)
            .await
            .expect("parar limpo");
        {
            use bollard::query_parameters::StopContainerOptionsBuilder;
            let sem_carencia = StopContainerOptionsBuilder::default().t(0).build();
            engine
                .stop_container(&sigkill_id, Some(sem_carencia))
                .await
                .expect("matar sigkill");
        }

        // Vida mínima de 3 s (produção: 30): o motor (6 s de pé) é service;
        // a tarefa não. A folga entre as duas classes é de propósito — com
        // vida mínima de 1 s a tarefa, numa VM carregada, às vezes levava ≥1 s
        // entre o Docker marcar o início e o `sh` sair, e parecia service.
        let regras = Regras {
            vida_minima: 3,
            janela_queda: 600,
            teto: 2,
            janela_teto: 1800,
        };
        let n = ciclo_com(&engine, &app.state, "queda", Env::Dev, &regras, agora()).await;
        assert_eq!(
            n,
            1,
            "1º ciclo religa só o motor: {:?}",
            religados(&app.state)
        );
        assert!(esta_rodando(&engine, &motor_id).await, "motor de volta");
        assert!(
            !esta_rodando(&engine, &tarefa_id).await,
            "tarefa não é religada"
        );
        assert!(
            !esta_rodando(&engine, &limpo_id).await,
            "parada limpa não é religada"
        );
        assert!(
            !esta_rodando(&engine, &sigkill_id).await,
            "SIGKILL (137) não é religado"
        );
        assert_eq!(
            eventos(&app.state, "sigkill"),
            1,
            "SIGKILL ganha UM aviso, não religamento"
        );

        // Cai de novo: 2º religamento; cai de novo: teto.
        espera_sair(&engine, &motor_id).await;
        let n = ciclo_com(&engine, &app.state, "queda", Env::Dev, &regras, agora()).await;
        assert_eq!(n, 1, "2º religamento: {:?}", religados(&app.state));
        espera_sair(&engine, &motor_id).await;
        assert_eq!(
            ciclo_com(&engine, &app.state, "queda", Env::Dev, &regras, agora()).await,
            0,
            "no teto não religa"
        );
        assert!(!esta_rodando(&engine, &motor_id).await);
        // O ciclo seguinte segue sem religar e SEM repetir o aviso.
        assert_eq!(
            ciclo_com(&engine, &app.state, "queda", Env::Dev, &regras, agora()).await,
            0
        );
        assert_eq!(eventos(&app.state, "religou"), 2);
        assert_eq!(
            eventos(&app.state, "parou de religar"),
            1,
            "um aviso de teto por janela"
        );
        assert_eq!(
            eventos(&app.state, "não religa"),
            1,
            "o aviso de SIGKILL não se repete a cada ciclo"
        );
        assert_eq!(
            eventos(&app.state, "queda/dev: motor"),
            3,
            "os eventos nomeiam o service"
        );

        // Limpeza
        for id in [&app_id, &motor_id, &tarefa_id, &limpo_id, &sigkill_id] {
            let _ = engine.remove_container(id, Some(rm.clone())).await;
        }
    }

    /// Folga de relógio do teste: `agora` vem de quem RODA o teste e `fim`
    /// vem do Docker, e aqui são máquinas diferentes (túnel até a engine) —
    /// medido em 30/12: a VM ~1,8 s à frente do Windows. `caiu` exige
    /// `fim <= agora`, então sem folga o container que saiu há 250 ms parece
    /// ter caído "no futuro". Em produção os dois relógios são o mesmo
    /// (fluxd e Docker na mesma VM) — a folga é só do teste.
    const FOLGA_DE_RELOGIO: i64 = 5;

    fn agora() -> i64 {
        crate::sleep::now_epoch() + FOLGA_DE_RELOGIO
    }
}
