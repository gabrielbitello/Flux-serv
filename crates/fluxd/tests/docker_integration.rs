//! Teste de integração com Docker REAL (F3): cria container dummy com as
//! labels da convenção, valida estado/alto via `DockerSource` e as ações
//! wake/pause/unpause/sleep. GATED: só roda com `FLUX_DOCKER_URL` apontando
//! para um engine (ex.: docker do WSL em tcp://127.0.0.1:2375). Sem a env,
//! o teste passa vazio — CI pode injetar o engine quando existir.

use flux_common::protocol::{ContainerState, Env};
use fluxd::decision::HostSource;
use fluxd::docker::{self, DockerSource};
use fluxd::state::State;

#[tokio::test(flavor = "multi_thread")]
async fn docker_source_ciclo_completo_de_estado() {
    if std::env::var("FLUX_DOCKER_URL").is_err() {
        eprintln!("pulado: FLUX_DOCKER_URL não definido — sem engine de Docker");
        return;
    }
    let Some(engine) = DockerSource::connect() else {
        eprintln!("pulado: Docker não conectou mesmo com FLUX_DOCKER_URL");
        return;
    };
    let st = State::in_memory().unwrap();
    st.register_project("teste", "name = \"teste\"", "h")
        .unwrap();
    let src = DockerSource::new(engine.clone(), &st);

    use bollard::query_parameters::RemoveContainerOptionsBuilder;
    let rm = RemoveContainerOptionsBuilder::default().force(true).build();

    // limpeza defensiva: rodada anterior pode ter deixado o dummy (CREATED
    // conta como Starting e suja o assert de ausência abaixo)
    let _ = engine
        .remove_container("flux-teste-dev-app-1", Some(rm.clone()))
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    // container ausente → Unknown (→ decisão trata como Starting)
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Unknown);

    let id = docker::create_dummy_container(&engine, "teste", Env::Dev)
        .await
        .expect("criar container dummy");

    // criado e nunca rodado → Starting; sem IP → sem alvo de proxy
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Starting);
    assert_eq!(src.proxy_target("teste", Env::Dev), None);

    // wake → Awake + alvo de proxy com IP
    src.wake("teste", Env::Dev).await.expect("wake");
    for _ in 0..10 {
        if src.env_state("teste", Env::Dev) == ContainerState::Awake {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Awake);
    let target = src
        .proxy_target("teste", Env::Dev)
        .expect("ip do container");
    assert!(target.contains(':'), "alvo precisa ser ip:porta — {target}");

    // pause/unpause (hibernação de prod, 11)
    src.pause("teste", Env::Dev).await.expect("pause");
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Paused);
    src.unpause("teste", Env::Dev).await.expect("unpause");
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Awake);

    // sleep → parado
    src.sleep("teste", Env::Dev).await.expect("sleep");
    assert_eq!(src.env_state("teste", Env::Dev), ContainerState::Sleeping);

    // limpeza — container dummy sai do engine
    engine
        .remove_container(&id, Some(rm))
        .await
        .expect("remover container dummy");
}

/// O container está rodando no engine (inspeciona; sem engine/erro = não).
async fn esta_rodando(engine: &bollard::Docker, id: &str) -> bool {
    engine
        .inspect_container(id, None)
        .await
        .ok()
        .and_then(|c| c.state)
        .is_some_and(|st| st.running.unwrap_or(false))
}

/// Para o dummy NA HORA (SIGKILL, sem carência). O `sleep` dele é PID 1 do
/// container e ignora SIGTERM: com a carência padrão (10 s) cada parada do
/// teste levaria 10 s e a confirmação veria o container ainda "rodando".
async fn para_ja(engine: &bollard::Docker, id: &str) {
    use bollard::query_parameters::StopContainerOptionsBuilder;
    let sem_carencia = StopContainerOptionsBuilder::default().t(0).build();
    engine
        .stop_container(id, Some(sem_carencia))
        .await
        .expect("parar dummy");
}

/// Corrida sono × wake (28/12): o pedido chega NO MEIO do sweep do sono. O
/// container que ainda está sendo parado consta `running` na listagem do wake
/// (é pulado) e sai dali a segundos — ficava parado com o projeto acordado. A
/// confirmação pós-wake religa exatamente esse; não religa container de tarefa
/// que terminou sozinho; e com o projeto dormindo de novo, não religa nada.
#[tokio::test(flavor = "multi_thread")]
async fn wake_no_meio_do_sono_e_religado_pela_confirmacao() {
    if std::env::var("FLUX_DOCKER_URL").is_err() {
        eprintln!("pulado: FLUX_DOCKER_URL não definido — sem engine de Docker");
        return;
    }
    let Some(engine) = DockerSource::connect() else {
        eprintln!("pulado: Docker não conectou mesmo com FLUX_DOCKER_URL");
        return;
    };
    use bollard::query_parameters::RemoveContainerOptionsBuilder;
    use flux_common::config::GlobalConfig;
    let rm = RemoveContainerOptionsBuilder::default().force(true).build();

    // limpeza defensiva (rodada anterior pode ter deixado os dummies)
    for nome in [
        "flux-corrida-dev-app-1",
        "flux-corrida-dev-worker-1",
        "flux-corrida-dev-migrate-1",
    ] {
        let _ = engine.remove_container(nome, Some(rm.clone())).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let st = State::in_memory().unwrap();
    st.register_project("corrida", "name = \"corrida\"", "h")
        .unwrap();
    let app = std::sync::Arc::new(fluxd::AppState::new(
        st,
        &GlobalConfig::default(),
        Some(engine.clone()),
    ));
    let app_id = docker::create_dummy_container(&engine, "corrida", Env::Dev)
        .await
        .expect("dummy app");
    let worker_id = docker::create_dummy_service(&engine, "corrida", Env::Dev, "worker")
        .await
        .expect("dummy worker");
    let migrate_id = docker::create_dummy_service(&engine, "corrida", Env::Dev, "migrate")
        .await
        .expect("dummy migrate");

    // projeto de pé
    docker::DockerSource::new(engine.clone(), &app.state)
        .wake("corrida", Env::Dev)
        .await
        .expect("acordar projeto");
    for _ in 0..10 {
        if esta_rodando(&engine, &worker_id).await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    assert!(
        esta_rodando(&engine, &app_id).await && esta_rodando(&engine, &worker_id).await,
        "projeto de pé"
    );
    // a tarefa migrate já tinha terminado sozinha (parada antes do wake)
    para_ja(&engine, &migrate_id).await;

    // o sweep do sono começa: o app já parou, o worker AINDA consta rodando
    para_ja(&engine, &app_id).await;
    // pedido chega: o wake religa o app e a tarefa parada (regra antiga), pula
    // o worker (rodando) — só ele estava rodando na listagem, só ele é alvo
    let confirmacao = std::time::Duration::from_secs(3);
    let acordou = docker::wake_com_confirmacao(&app, "corrida", Env::Dev, confirmacao)
        .await
        .expect("wake no meio do sono");
    assert!(acordou, "o app estava parado — o wake religa");
    assert!(
        esta_rodando(&engine, &migrate_id).await,
        "o wake religa a tarefa parada (regra antiga, mantida)"
    );
    // o sweep termina de parar o worker; a tarefa que o wake religou termina
    // de novo sozinha
    para_ja(&engine, &worker_id).await;
    para_ja(&engine, &migrate_id).await;
    assert!(!esta_rodando(&engine, &worker_id).await);

    // confirmação: o app segue acordado → só o worker volta
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    assert!(
        esta_rodando(&engine, &worker_id).await,
        "confirmação pós-wake religa o worker"
    );
    assert!(
        !esta_rodando(&engine, &migrate_id).await,
        "tarefa que terminou sozinha não é religada"
    );

    // de novo, mas o projeto dorme intocado antes da confirmação: nada religa
    para_ja(&engine, &app_id).await;
    let acordou = docker::wake_com_confirmacao(&app, "corrida", Env::Dev, confirmacao)
        .await
        .expect("wake (2)");
    assert!(acordou);
    para_ja(&engine, &app_id).await;
    para_ja(&engine, &worker_id).await;
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    assert!(
        !esta_rodando(&engine, &worker_id).await,
        "projeto dormindo de novo: a confirmação não religa"
    );

    // limpeza — os dummies saem do engine
    for id in [&app_id, &worker_id, &migrate_id] {
        let _ = engine.remove_container(id, Some(rm.clone())).await;
    }
}
