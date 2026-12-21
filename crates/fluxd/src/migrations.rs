//! Pipeline de migrations (F5, spec 05): diff por hash contra
//! `migration_state` (laravel) ou `migrate_cmd` por execução (node/rust — a
//! idempotência é do comando, 06). PROD nunca reconstrói: migration mutada é
//! ERRO e bloqueia. Execução é sempre DENTRO do container, via `docker exec`.
//!
//! Seed (05): a seed só existe no REBUILD de dev (`migrate:fresh` +
//! `db:seed --force` como exec separado, para a saída do seeder aparecer no
//! evento). Precedência: CLI (`Some`) > toml `[db].seed_on_rebuild` > default
//! da spec (true). PROD NUNCA semeia — nem com `Some(true)`: o parâmetro não
//! alcança o caminho de prod (05: "nunca aplicar seed em prod").
//! Seeders extras (21/12): `[db] extra_seeders` rodam DEPOIS do `db:seed`
//! padrão, um exec por classe — o `--class` troca o root seeder do artisan,
//! então "tudo" é a SEQUÊNCIA, não um argumento anexado ao seed padrão.
//!
//! Janela de silêncio (5 s sem mutação, inotify) pertence ao fluxo de sync
//! (F2) — quem chama `ensure_schema` já passou pela janela.

use bollard::Docker;
use flux_common::config::{ProjectToml, RebuildPolicy};
use flux_common::protocol::Env;

use crate::docker::{self, find_app_container};
use crate::events;
use crate::state::State;

/// Ação de schema no DEV, decidida por `[db] rebuild_policy` + plano de
/// migrations (05). PROD nunca passa por aqui — lá o pipeline é incremental
/// e migration mutada bloqueia. Pura, testável sem Docker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcaoDevSchema {
    /// `migrate:fresh` — banco descartado e reconstruído.
    Reconstruir { motivo: String },
    /// `migrate` incremental com as migrations novas.
    Migrar,
    /// Nada a fazer (plano vazio, policy auto).
    Nada,
    /// Pipeline pulado por `rebuild_policy = never` — evento explícito.
    Pulado,
}

/// Decisão do dev (05): `never` pula tudo (aviso com o número de migrations
/// pendentes na mão do chamador); `always` reconstrói em TODO dev up, plano
/// limpo ou não; `auto` é o comportamento histórico — mutada reconstrói,
/// nova migra, vazio não faz nada.
pub fn acao_dev(policy: RebuildPolicy, mutadas: usize, novas: usize) -> AcaoDevSchema {
    match policy {
        RebuildPolicy::Never => AcaoDevSchema::Pulado,
        RebuildPolicy::Always => AcaoDevSchema::Reconstruir {
            motivo: "rebuild_policy = always".into(),
        },
        RebuildPolicy::Auto => {
            if mutadas > 0 {
                AcaoDevSchema::Reconstruir {
                    motivo: "migration aplicada foi mutada".into(),
                }
            } else if novas > 0 {
                AcaoDevSchema::Migrar
            } else {
                AcaoDevSchema::Nada
            }
        }
    }
}

/// Diff do estado aplicado vs. o que está no disco agora (laravel).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationPlan {
    pub to_apply: Vec<String>,
    pub mutated: Vec<String>,
    pub deleted: Vec<String>,
}

pub fn plan_migrations(
    applied: &[(String, String)],
    current: &[(String, String)],
) -> MigrationPlan {
    let mut plan = MigrationPlan::default();
    for (file, sha) in current {
        match applied.iter().find(|(f, _)| f == file) {
            None => plan.to_apply.push(file.clone()),
            Some((_, sha_aplicada)) => {
                if sha_aplicada != sha {
                    plan.mutated.push(file.clone());
                }
            }
        }
    }
    plan.deleted = applied
        .iter()
        .filter(|(f, _)| !current.iter().any(|(cf, _)| cf == f))
        .map(|(f, _)| f.clone())
        .collect();
    plan
}

/// Precedência da seed (05): CLI (`cli`) vence o toml (`toml`), que vence o
/// default da spec — `true` (05, linha 158: "seed_on_rebuild ... default
/// true"; o fresh de dev semeia por padrão). Pura, para teste sem engine.
pub fn resolver_seed(cli: Option<bool>, toml: Option<bool>) -> bool {
    cli.or(toml).unwrap_or(true)
}

/// Resultado do ciclo de schema — cada variante vira linha de log/painel.
#[derive(Debug, PartialEq, Eq)]
pub enum SchemaOutcome {
    /// laravel: migrations novas aplicadas; dev com mutação → banco
    /// reconstruído (`fresh`), sem distinguir aqui.
    LaravelRan { fresh: bool, aplicadas: usize },
    /// node/rust: `migrate_cmd` rodou (saída anexada).
    MigrateCmd { output: String },
    /// stack sem pipeline de schema — aviso explícito, nunca silêncio (06).
    NoPipeline,
}

/// Executa o ciclo completo de schema do projeto sem override de seed —
/// decide pelo flux.toml (05). Wrapper fino sobre `ensure_schema_com_seed`;
/// a assinatura antiga segue de pé para os chamadores existentes (api.rs).
/// # Erro
/// Prod com migration mutada — bloqueia SEMPRE (05: imutável, sem flag).
pub async fn ensure_schema(
    docker: &Docker,
    st: &State,
    name: &str,
    env: Env,
    toml_src: &str,
    files: &[(String, String)],
) -> Result<SchemaOutcome, String> {
    ensure_schema_com_seed(docker, st, name, env, toml_src, files, None).await
}

/// Como `ensure_schema`, com override de seed da CLI (05: `flux db fresh
/// --seed` / `--no-seed` força uma vez). `seed: Some(v)` vence o toml;
/// `None` = decidir por `[db].seed_on_rebuild`; ausente nos dois = default
/// da spec (true). Prod ignora o parâmetro por inteiro — nunca semeia.
/// # Erro
/// Prod com migration mutada; exec falho de migrate/seed no rebuild de dev.
pub async fn ensure_schema_com_seed(
    docker: &Docker,
    st: &State,
    name: &str,
    env: Env,
    toml_src: &str,
    files: &[(String, String)],
    seed: Option<bool>,
) -> Result<SchemaOutcome, String> {
    let toml = ProjectToml::parse_str(toml_src)
        .map_err(|e| format!("flux.toml de {name} inválido: {e}"))?;
    let framework = toml.framework();
    let seed_on_rebuild = resolver_seed(seed, toml.db.as_ref().and_then(|d| d.seed_on_rebuild));
    let migrate_cmd = toml.db.as_ref().and_then(|d| d.migrate_cmd.clone());
    let policy = toml
        .db
        .as_ref()
        .map(|d| d.rebuild_policy())
        .unwrap_or_default();
    let extras = extras_do_toml(name, &toml)?;
    // A decisão do seed é pura e fica aqui; `ensure_laravel` só executa.
    let passos = passos_seed(seed_on_rebuild, &extras);

    match framework {
        flux_common::framework::Framework::Laravel => {
            ensure_laravel(docker, st, name, env, files, &passos, policy).await
        }
        _ => match migrate_cmd {
            Some(cmd) if !cmd.is_empty() => {
                let (output, code) = exec_in_container(docker, name, env, &cmd).await?;
                if code != 0 {
                    return Err(format!(
                        "{name}/{env}: migrate_cmd falhou (exit {code}): {output}"
                    ));
                }
                events::event(
                    st,
                    "info",
                    "db",
                    &format!("{name}/{env}: migrate_cmd rodou ({framework})"),
                );
                Ok(SchemaOutcome::MigrateCmd { output })
            }
            _ => {
                let msg = format!(
                    "{name}/{env}: framework {framework} sem [db] migrate_cmd — sem pipeline de schema (aviso, não erro)"
                );
                events::event(st, "warn", "db", &msg);
                Ok(SchemaOutcome::NoPipeline)
            }
        },
    }
}

async fn ensure_laravel(
    docker: &Docker,
    st: &State,
    name: &str,
    env: Env,
    files: &[(String, String)],
    // Passos do seed de dev já decididos (`passos_seed`): vazio = sem seed.
    // Só o rebuild de dev executa; prod nunca semeia.
    passos: &[String],
    policy: RebuildPolicy,
) -> Result<SchemaOutcome, String> {
    let applied = st.migration_rows(name, env).map_err(|e| e.to_string())?;
    let plan = plan_migrations(&applied, files);

    if !plan.deleted.is_empty() {
        events::event(
            st,
            "warn",
            "db",
            &format!(
                "{name}/{env}: migrations apagadas do disco (estado mantém hash): {:?}",
                plan.deleted
            ),
        );
    }

    match env {
        Env::Prod => {
            if !plan.mutated.is_empty() {
                return Err(format!(
                    "{name}/prod: migration JÁ APLICADA foi mutada — deploy bloqueado (05): {:?}. Crie migration nova; desfazer a mutação no arquivo original ou `flux db prod-mutated --ack` (auditado)",
                    plan.mutated
                ));
            }
            if plan.to_apply.is_empty() {
                return Ok(SchemaOutcome::LaravelRan {
                    fresh: false,
                    aplicadas: 0,
                });
            }
            let (_, code) =
                exec_in_container(docker, name, env, "php artisan migrate --force").await?;
            if code != 0 {
                return Err(format!("{name}/prod: migrate falhou (exit {code})"));
            }
            for f in &plan.to_apply {
                if let Some((_, sha)) = files.iter().find(|(cf, _)| cf == f) {
                    st.record_migration(name, env, f, sha)
                        .map_err(|e| e.to_string())?;
                }
            }
            events::event(
                st,
                "info",
                "db",
                &format!(
                    "{name}/prod: {} migration(ns) aplicadas",
                    plan.to_apply.len()
                ),
            );
            Ok(SchemaOutcome::LaravelRan {
                fresh: false,
                aplicadas: plan.to_apply.len(),
            })
        }
        Env::Dev => {
            // [db] rebuild_policy decide (05); mutação do plano segue valendo
            // em auto — a decisão pura está em `acao_dev`, testada sem Docker.
            match acao_dev(policy, plan.mutated.len(), plan.to_apply.len()) {
                AcaoDevSchema::Pulado => {
                    events::event(
                        st,
                        "info",
                        "db",
                        &format!(
                            "{name}/dev: pipeline de schema PULADO (rebuild_policy = never): \
                             {} nova(s), {} mutada(s) não aplicadas — rode `flux db fresh` \
                             ou troque a policy para aplicar",
                            plan.to_apply.len(),
                            plan.mutated.len()
                        ),
                    );
                    Ok(SchemaOutcome::NoPipeline)
                }
                AcaoDevSchema::Nada => Ok(SchemaOutcome::LaravelRan {
                    fresh: false,
                    aplicadas: 0,
                }),
                AcaoDevSchema::Reconstruir { motivo } => {
                    // Banco dev é descartável por definição: reconstrói (05).
                    // Seed é exec SEPARADO (`db:seed --force`) e não a flag
                    // `--seed` do fresh, para a saída do seeder aparecer no
                    // evento — e para falha de seed não ficar engolida no exit
                    // code do migrate:fresh (nada silencioso).
                    let (_, code) =
                        exec_in_container(docker, name, env, "php artisan migrate:fresh --force")
                            .await?;
                    if code != 0 {
                        return Err(format!("{name}/dev: migrate:fresh falhou (exit {code})"));
                    }
                    // Seed padrão + `[db] extra_seeders`, um exec por passo.
                    let saida_seed = sembrar_dev(docker, name, passos).await?;
                    st.clear_migrations(name, env).map_err(|e| e.to_string())?;
                    for (f, sha) in files {
                        st.record_migration(name, env, f, sha)
                            .map_err(|e| e.to_string())?;
                    }
                    // Saída do seeder vai no evento (linha única — o painel é
                    // log); sem seed não há o que anexar. O motivo da
                    // reconstrução distingue policy always de mutação real.
                    let cauda_seed = saida_seed
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    let sufixo_seed = if cauda_seed.is_empty() {
                        String::new()
                    } else {
                        format!("; saída: {cauda_seed}")
                    };
                    let causa = if plan.mutated.is_empty() {
                        motivo
                    } else {
                        format!("{motivo}: {:?}", plan.mutated)
                    };
                    // O que semeou além do padrão fica dizível no evento — a
                    // marca sai da MESMA lista que rodou.
                    let marca = marca_extras(passos);
                    events::event(
                        st,
                        "info",
                        "db",
                        &format!(
                            "{name}/dev: banco reconstruído ({causa}; seed={}{marca}{sufixo_seed})",
                            !passos.is_empty()
                        ),
                    );
                    Ok(SchemaOutcome::LaravelRan {
                        fresh: true,
                        aplicadas: files.len(),
                    })
                }
                AcaoDevSchema::Migrar => {
                    let (_, code) =
                        exec_in_container(docker, name, env, "php artisan migrate --force").await?;
                    if code != 0 {
                        return Err(format!("{name}/dev: migrate falhou (exit {code})"));
                    }
                    for f in &plan.to_apply {
                        if let Some((_, sha)) = files.iter().find(|(cf, _)| cf == f) {
                            st.record_migration(name, env, f, sha)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    events::event(
                        st,
                        "info",
                        "db",
                        &format!(
                            "{name}/dev: {} migration(ns) aplicadas",
                            plan.to_apply.len()
                        ),
                    );
                    Ok(SchemaOutcome::LaravelRan {
                        fresh: false,
                        aplicadas: plan.to_apply.len(),
                    })
                }
            }
        }
    }
}

/// `docker exec` no container app do projeto — o ÚNICO caminho de execução
/// (07: nenhum shell fora daqui, compose via plugin, resto é API).
async fn exec_in_container(
    docker: &Docker,
    name: &str,
    env: Env,
    cmd: &str,
) -> Result<(String, i64), String> {
    let Some(c) = find_app_container(docker, &docker::compose_project(name, env)).await else {
        return Err(format!(
            "{name}/{env}: container app não encontrado para executar: {cmd}"
        ));
    };
    let id =
        c.id.clone()
            .ok_or_else(|| format!("{name}/{env}: container sem id"))?;
    // L3.3: esqueleto ÚNICO em docker::exec_no_app. Wrap `sh -c` mantido
    // (migrations recebe string única); workdir não setado (container
    // default); teto GENEROSO de 4 MiB — antes NÃO HAVIA teto (saída infinita
    // encheria a memória do fluxd). Mudança DECLARADA: saída acima do teto
    // com o exec rodando → exit -1 → tratado como falha (nunca falso
    // sucesso).
    const TETO_MIGRACOES: usize = 4 * 1024 * 1024;
    let out = docker::exec_no_app(
        docker,
        &format!("{name}/{env}"),
        &id,
        &docker::ExecSpec {
            cmd: vec![cmd.to_owned()],
            wrap_sh: true,
            workdir: None,
            teto_bytes: Some(TETO_MIGRACOES),
        },
    )
    .await?;
    Ok((out.saida.trim_end().to_owned(), out.code))
}

/// Fresh FORÇADO de dev por comando (`flux db fresh`, pedido do Gabriel
/// 14/10): reconstrói o schema MESMO sem migration mutada, com seed
/// controlável (mesma precedência da pipeline) e os MESMOS passos do rebuild
/// (`sembrar_dev`: seed padrão + `[db] extra_seeders`). Mudança DECLARADA
/// (21/12): antes era um `migrate:fresh --force --seed` só, sem extras.
/// PROD NUNCA: bloqueio incondicional antes de qualquer efeito (05).
/// Framework não-laravel = erro honesto (não há `fresh` genérico fora do
/// artisan).
pub async fn fresh_dev_forcado(
    docker: &Docker,
    st: &State,
    name: &str,
    toml_src: &str,
    seed: Option<bool>,
) -> Result<String, String> {
    let toml = ProjectToml::parse_str(toml_src)
        .map_err(|e| format!("flux.toml de {name} inválido: {e}"))?;
    if toml.framework() != flux_common::framework::Framework::Laravel {
        return Err(format!(
            "{name}: fresh forçado só existe para laravel (framework atual: {}). \
             Para node/rust, use o migrate_cmd do projeto.",
            toml.framework()
        ));
    }
    let seed_ligado = resolver_seed(seed, toml.db.as_ref().and_then(|d| d.seed_on_rebuild));
    let extras = extras_do_toml(name, &toml)?;
    // MESMOS passos do rebuild (fonte única): `migrate:fresh` sem a flag
    // `--seed`, e o seed como exec separado — padrão + `[db] extra_seeders`.
    let cmd = "php artisan migrate:fresh --force";
    let (out_fresh, code) = exec_in_container(docker, name, Env::Dev, cmd).await?;
    if code != 0 {
        return Err(format!(
            "{name}/dev: {cmd} falhou (exit {code}): {out_fresh}"
        ));
    }
    let passos = passos_seed(seed_ligado, &extras);
    let out_seed = sembrar_dev(docker, name, &passos).await?;
    // Fresh apagou TODAS as tabelas — a trilha de migrations aplicadas também.
    st.clear_migrations(name, Env::Dev)
        .map_err(|e| e.to_string())?;
    events::event(
        st,
        "warn",
        "db",
        &format!(
            "{name}/dev: RECONSTRUÍDO por comando ({cmd}; seed={}{}) — dados de dev apagados",
            !passos.is_empty(),
            marca_extras(&passos)
        ),
    );
    Ok([out_fresh, out_seed]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Seeders extras de `[db] extra_seeders`, validados — o erro cita o projeto.
pub(crate) fn extras_do_toml(name: &str, toml: &ProjectToml) -> Result<Vec<String>, String> {
    match toml.db.as_ref() {
        Some(d) => d.extra_seeders(),
        None => Ok(Vec::new()),
    }
    .map_err(|e| format!("flux.toml de {name} inválido: {e}"))
}

/// Passos de seed do DEV, nesta ordem: o `db:seed` padrão e depois cada
/// seeder de `[db] extra_seeders`, um exec por classe. É uma SEQUÊNCIA e não
/// um argumento a mais no seed padrão porque o `--class` do artisan troca o
/// root seeder (`Database\Seeders\DatabaseSeeder`) — anexado ao `db:seed`,
/// ele descartaria o seed base. A classe vai entre ASPAS SIMPLES: sem elas o
/// `sh -c` de `exec_in_container` come o `\` do namespace (`\S` vira `S`).
/// `seed = false` (CLI `--no-seed` ou `seed_on_rebuild = false`) desliga os
/// extras junto — nada semeia. Pura, para teste sem engine.
pub(crate) fn passos_seed(seed: bool, extras: &[String]) -> Vec<String> {
    if !seed {
        return Vec::new();
    }
    let mut passos = vec!["php artisan db:seed --force".to_owned()];
    passos.extend(
        extras
            .iter()
            .map(|classe| format!("php artisan db:seed --force --class='{classe}'")),
    );
    passos
}

/// `+N extra_seeders` quando a lista de passos passa do seed padrão — a
/// marca sai da MESMA lista que rodou, então nunca discorda do evento.
fn marca_extras(passos: &[String]) -> String {
    match passos.len() {
        0..=1 => String::new(),
        n => format!(" +{} extra_seeders", n - 1),
    }
}

/// Semeia o DEV executando os passos de `passos_seed`, um exec por passo: a
/// saída de cada seeder aparece e a falha de qualquer um reprova com o
/// passo e a saída — nunca engolida no exit de outro comando. Lista vazia =
/// nada semeia. Só chamado logo após um `migrate:fresh`. Devolve a saída
/// concatenada.
async fn sembrar_dev(docker: &Docker, name: &str, passos: &[String]) -> Result<String, String> {
    let mut saidas = Vec::new();
    for passo in passos {
        let (out, code) = exec_in_container(docker, name, Env::Dev, passo).await?;
        if code != 0 {
            return Err(format!(
                "{name}/dev: {passo} falhou após o fresh (exit {code}): {out}"
            ));
        }
        if !out.is_empty() {
            saidas.push(out);
        }
    }
    Ok(saidas.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// `[db] rebuild_policy` decide a ação do dev SEM tocar no plano além do
    /// que o auto já fazia (05).
    #[test]
    fn acao_dev_segue_a_policy() {
        use RebuildPolicy::{Always, Auto, Never};
        // auto (default): comportamento histórico intacto.
        assert_eq!(acao_dev(Auto, 0, 0), AcaoDevSchema::Nada);
        assert_eq!(acao_dev(Auto, 0, 2), AcaoDevSchema::Migrar);
        assert_eq!(
            acao_dev(Auto, 1, 0),
            AcaoDevSchema::Reconstruir {
                motivo: "migration aplicada foi mutada".into()
            }
        );
        // always: reconstrói mesmo com plano limpo.
        assert_eq!(
            acao_dev(Always, 0, 0),
            AcaoDevSchema::Reconstruir {
                motivo: "rebuild_policy = always".into()
            }
        );
        assert_eq!(
            acao_dev(Always, 0, 3),
            AcaoDevSchema::Reconstruir {
                motivo: "rebuild_policy = always".into()
            }
        );
        // never: pula tudo — novas e mutadas ficam pendentes, com aviso.
        assert_eq!(acao_dev(Never, 0, 0), AcaoDevSchema::Pulado);
        assert_eq!(acao_dev(Never, 2, 5), AcaoDevSchema::Pulado);
    }

    #[test]
    fn diff_classifica_novas_mutadas_e_apagadas() {
        let applied = pair(&[
            ("2024_a.php", "hash_a"),
            ("2024_b.php", "hash_b"),
            ("2024_c.php", "hash_c"),
        ]);
        let current = pair(&[
            ("2024_a.php", "hash_a"),
            ("2024_b.php", "hash_MUTADA"),
            ("2024_d.php", "hash_d"),
        ]);
        let plan = plan_migrations(&applied, &current);
        assert_eq!(plan.to_apply, vec!["2024_d.php".to_owned()]);
        assert_eq!(plan.mutated, vec!["2024_b.php".to_owned()]);
        assert_eq!(plan.deleted, vec!["2024_c.php".to_owned()]);
    }

    #[test]
    fn diff_limpo_e_vazio() {
        let applied = pair(&[("a.php", "h1")]);
        let plan = plan_migrations(&applied, &applied);
        assert_eq!(plan, MigrationPlan::default());
        assert_eq!(plan_migrations(&[], &[]), MigrationPlan::default());
    }

    #[test]
    fn precedencia_da_seed_cli_vence_toml_vence_default_da_spec() {
        assert!(
            !resolver_seed(Some(false), Some(true)),
            "CLI --no-seed vence o toml true"
        );
        assert!(
            resolver_seed(Some(true), Some(false)),
            "CLI --seed vence o toml false"
        );
        assert!(resolver_seed(None, Some(true)), "toml true vale sem CLI");
        assert!(!resolver_seed(None, Some(false)), "toml false vale sem CLI");
        assert!(
            resolver_seed(None, None),
            "CLI e toml ausentes = default da spec 05 (true) — fresh de dev semeia por padrão"
        );
    }

    /// Seed de dev = `db:seed` padrão e DEPOIS cada `[db] extra_seeders`,
    /// um exec por classe — o `--class` do artisan SUBSTITUI o root seeder,
    /// por isso não existe argumento único. Classe entre aspas simples: sem
    /// elas o `sh -c` come o `\` do namespace. Seed desligado = nada semeia.
    #[test]
    fn passos_seed_padrao_primeiro_depois_extras_entre_aspas_simples() {
        assert!(passos_seed(false, &[]).is_empty(), "seed desligado");
        assert_eq!(
            passos_seed(true, &[]),
            vec!["php artisan db:seed --force".to_owned()],
            "sem extras = comportamento de sempre"
        );
        let extras = vec![
            "Database\\Seeders\\Local\\CmsLocalSeeder".to_owned(),
            "Database\\Seeders\\Local\\PagesV2LocalSeeder".to_owned(),
        ];
        assert_eq!(
            passos_seed(true, &extras),
            vec![
                "php artisan db:seed --force".to_owned(),
                "php artisan db:seed --force --class='Database\\Seeders\\Local\\CmsLocalSeeder'".to_owned(),
                "php artisan db:seed --force --class='Database\\Seeders\\Local\\PagesV2LocalSeeder'".to_owned(),
            ],
            "ordem declarada, cada classe num passo próprio"
        );
        assert!(
            passos_seed(false, &extras).is_empty(),
            "--no-seed desliga os extras junto"
        );
    }

    /// Os extras saem do toml já validados com o projeto citado, e o evento
    /// só marca `+N extra_seeders` quando o seed roda de fato.
    #[test]
    fn extras_do_toml_e_a_marca_do_evento_seguem_o_seed() {
        let sem = ProjectToml::parse_str("name = \"vippers\"\n").unwrap();
        assert!(extras_do_toml("vippers", &sem).unwrap().is_empty());

        let com = ProjectToml::parse_str(
            "name = \"vippers\"\n[db]\nextra_seeders = ['Database\\Seeders\\Local\\CmsLocalSeeder']\n",
        )
        .unwrap();
        let extras = extras_do_toml("vippers", &com).unwrap();
        assert_eq!(extras.len(), 1);
        // A marca vem da lista que roda: só aparece com extras E seed ligado.
        assert_eq!(
            marca_extras(&passos_seed(true, &extras)),
            " +1 extra_seeders"
        );
        assert_eq!(
            marca_extras(&passos_seed(false, &extras)),
            "",
            "seed desligado = sem marca"
        );
        assert_eq!(
            marca_extras(&passos_seed(true, &[])),
            "",
            "sem extras = sem marca"
        );

        let ruim = ProjectToml::parse_str("[db]\nextra_seeders = ['rm -rf /']\n").unwrap();
        let err = extras_do_toml("vippers", &ruim).unwrap_err();
        assert!(
            err.starts_with("flux.toml de vippers inválido: db.extra_seeders[0]"),
            "erro: {err}"
        );
    }
}
