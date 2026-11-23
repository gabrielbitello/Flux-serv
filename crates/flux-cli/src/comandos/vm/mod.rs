//! vm (F1 parcial): ciclo de energia da VM VirtualBox NO HOST Windows.
//! Fonte única de "como ligar/desligar a VM certo" — o VBoxManage nunca é
//! chamado na mão nem por script externo; a task `FluxVMAutostart` do logon
//! chama ESTE comando. Só faz sentido no host: dentro da VM recusa com causa.
//!
//! Estado salvo: ao desligar ou reiniciar o Windows o frontend headless do
//! VirtualBox salva o estado da VM. No 7.2.x o RESTORE dessa VM falha no
//! virtio-scsi (`VERR_SSM_LOAD_CONFIG_MISMATCH`, bug presente até a `main`) e
//! ela fica `aborted-saved` — foi assim que a VM passou um dia fora em 22/11.
//! Duas defesas: a sentinela (`sentinela.rs`) desliga a VM limpa antes de o
//! Windows encerrar a sessão; se ainda sobrar estado que não restaura, `start`
//! descarta e liga fria sozinho (o autostart do logon roda sem ninguém olhando).

/// Caminho canônico do VBoxManage (fora do PATH do Git Bash — armadilha
/// mordida no recovery de 06/11).
const VBOXMANAGE: &str = "C:\\Program Files\\Oracle\\VirtualBox\\VBoxManage.exe";
/// Nome da VM registrada no VirtualBox (`E:\flux\vms\Flux`).
const VM_NOME: &str = "Flux";
/// Teto do desligar graceful: ACPI ignorado (guest wedged) = erro orientando
/// `--forcar` em vez de CLI pendurado.
const TETO_GRACEFUL_SECS: u64 = 120;
/// Teto do boot depois do `startvm`.
const TETO_BOOT_SECS: u64 = 20;
/// Teto de cada comando de energia (startvm, discardstate, controlvm).
const TETO_COMANDO: Duration = Duration::from_secs(60);
/// Teto de cada consulta de estado. É a chamada que a sentinela de
/// desligamento faz com o Windows esperando por ela: curta de propósito.
const TETO_ESTADO: Duration = Duration::from_secs(15);
/// Sonda o estado a cada passo durante uma espera.
const PASSO_ESPERA: Duration = Duration::from_secs(1);
/// Por que um estado salvo está sendo descartado — mesma explicação no
/// `start` (entrada já em `aborted-saved`) e no meio do restore quebrado.
const AVISO_SALVO_FALHO: &str = "aviso: o estado salvo da VM não restaura (VirtualBox 7.2.x, \
     virtio-scsi) — descartando e ligando fria. O guest volta como num corte de \
     energia no instante em que o estado foi salvo.";

mod sentinela;

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
enum Estado {
    Desligada,
    NoAr,
    /// `saved`: estado salvo no disco — `startvm` restaura.
    Salvo,
    /// `aborted-saved`: tem estado salvo, mas ele JÁ falhou ao restaurar.
    SalvoFalho,
    /// `aborted`: o processo da VM morreu sem salvar — `startvm` liga fria.
    Abortada,
    /// Qualquer outro `VMState`: transição (`saving`, `restoring`), `paused`
    /// ou valor que este código não conhece.
    Outro(String),
}

/// O que o `start` faz com cada estado.
#[derive(Debug, PartialEq)]
enum AcaoStart {
    JaNoAr,
    /// `startvm`: liga fria ou restaura o estado salvo.
    Startvm,
    /// O estado salvo não restaura: `discardstate` antes do `startvm`.
    DescartarEStartvm,
    Recusar,
}

fn decisao_start(estado: &Estado) -> AcaoStart {
    match estado {
        Estado::NoAr => AcaoStart::JaNoAr,
        Estado::Desligada | Estado::Abortada | Estado::Salvo => AcaoStart::Startvm,
        Estado::SalvoFalho => AcaoStart::DescartarEStartvm,
        Estado::Outro(_) => AcaoStart::Recusar,
    }
}

/// O que o `stop` faz com cada estado, com ou sem `--forcar`.
#[derive(Debug, PartialEq)]
enum AcaoStop {
    JaDesligada,
    /// ACPI + espera o `poweroff` até o teto.
    Graceful,
    /// `controlvm poweroff`: mata sem flush — só com `--forcar`.
    CorteSeco,
    /// `discardstate`: joga fora um estado salvo sem VM rodando — só com `--forcar`.
    DescartarEstado,
    Recusar,
}

fn decisao_stop(estado: &Estado, forcar: bool) -> AcaoStop {
    match (estado, forcar) {
        (Estado::Desligada, _) => AcaoStop::JaDesligada,
        (Estado::NoAr, false) => AcaoStop::Graceful,
        (Estado::Salvo | Estado::SalvoFalho | Estado::Abortada, true) => AcaoStop::DescartarEstado,
        (Estado::NoAr | Estado::Outro(_), true) => AcaoStop::CorteSeco,
        (_, _) => AcaoStop::Recusar,
    }
}

/// Estado pelo `showvminfo --machinereadable` — a única linha que importa é
/// `VMState="x"`.
fn estado_da_saida(saida: &str) -> Estado {
    let valor = saida
        .lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("VMState=\""));
    match valor {
        Some(v) => classificar(v.trim_end_matches('"')),
        None => Estado::Outro("sem VMState na saída do VBoxManage".to_string()),
    }
}

fn classificar(vm_state: &str) -> Estado {
    match vm_state {
        "poweroff" => Estado::Desligada,
        "running" => Estado::NoAr,
        "saved" => Estado::Salvo,
        "aborted-saved" => Estado::SalvoFalho,
        "aborted" => Estado::Abortada,
        outro => Estado::Outro(outro.to_string()),
    }
}

/// Nome do estado para quem lê o terminal, com o que fazer em cada um.
fn rotulo(estado: &Estado) -> String {
    match estado {
        Estado::Desligada => "desligada (poweroff)".to_string(),
        Estado::NoAr => "no ar (running)".to_string(),
        Estado::Salvo => "com estado salvo (saved) — `flux vm start` tenta restaurar".to_string(),
        Estado::SalvoFalho => {
            "estado salvo que NÃO restaura (aborted-saved) — `flux vm start` descarta e liga fria"
                .to_string()
        }
        Estado::Abortada => "abortada (aborted) — `flux vm start` liga fria".to_string(),
        Estado::Outro(e) => format!("estado `{e}`"),
    }
}

/// Teto de uma espera. Vencido, `restante()` é None — e as chamadas ao
/// VBoxManage feitas DENTRO da espera recebem o restante como teto, então o
/// prazo vale mesmo com o hipervisor sem responder.
#[derive(Debug, Clone, Copy)]
struct Prazo {
    fim: Instant,
}

impl Prazo {
    fn de(secs: u64) -> Self {
        Self {
            fim: Instant::now() + Duration::from_secs(secs),
        }
    }

    fn restante(&self) -> Option<Duration> {
        let falta = self.fim.saturating_duration_since(Instant::now());
        (falta > Duration::ZERO).then_some(falta)
    }

    /// Teto de uma chamada feita DENTRO da espera: nunca passa do restante
    /// (nem do máximo do tipo de chamada).
    fn teto_de(&self, max: Duration) -> Option<Duration> {
        self.restante().map(|falta| falta.min(max))
    }
}

/// Resultado de um comando: exit code + stdout + stderr. Os dois ficam com a
/// gente porque o VBoxManage escreve a falha do `startvm` no stdout.
#[derive(Debug)]
struct Saida {
    codigo: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Saida {
    fn sucesso(&self) -> bool {
        self.codigo == Some(0)
    }
}

/// Causa legível de um comando que falhou: o stderr ou, vazio ele, o stdout —
/// nunca uma string vazia. Só o stderr aparecia, e `startvm falhou: ` sem nada
/// depois escondeu o restore quebrado de 22/11 (autostart-vm.log).
fn causa_de(saida: &Saida) -> String {
    let stderr = saida.stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    let stdout = saida.stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_string();
    }
    format!("exit {:?}", saida.codigo)
}

fn ler_tudo<R: Read>(mut leitor: Option<R>) -> String {
    let mut bytes = Vec::new();
    if let Some(l) = leitor.as_mut() {
        let _ = l.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Roda um comando com teto: passou do teto, o processo é morto e sobe erro
/// com a causa. Sem teto, um VBoxManage travado pendura o CLI — e, na
/// sentinela, pendura o desligamento do Windows.
///
/// Dois leitores drenam stdout e stderr em threads (pipe cheio sem leitor
/// trava o filho). No teto eles NÃO são esperados: se algum neto herdou o
/// pipe, o `join` bloquearia para sempre. O processo já foi morto e recolhido;
/// os leitores morrem sozinhos quando o pipe fechar.
fn rodar_com_teto(mut cmd: Command, rotulo: &str, teto: Duration) -> Result<Saida, String> {
    let mut filho = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{rotulo} não lançado: {e}"))?;
    let stdout = filho.stdout.take();
    let stderr = filho.stderr.take();
    let t_stdout = thread::spawn(move || ler_tudo(stdout));
    let t_stderr = thread::spawn(move || ler_tudo(stderr));
    let fim = Instant::now() + teto;
    let codigo = loop {
        match filho.try_wait() {
            Ok(Some(pronto)) => break pronto.code(),
            Ok(None) => {}
            Err(e) => {
                let _ = filho.kill();
                let _ = filho.wait();
                return Err(format!("{rotulo}: falha ao esperar o processo: {e}"));
            }
        }
        if Instant::now() >= fim {
            let _ = filho.kill();
            let _ = filho.wait();
            return Err(format!(
                "{rotulo} não respondeu em {} s — processo morto",
                teto.as_secs()
            ));
        }
        thread::sleep(Duration::from_millis(100));
    };
    Ok(Saida {
        codigo,
        stdout: t_stdout.join().unwrap_or_default(),
        stderr: t_stderr.join().unwrap_or_default(),
    })
}

fn vboxmanage() -> std::process::Command {
    if !std::path::Path::new(VBOXMANAGE).exists() {
        eprintln!(
            "erro: VBoxManage não está em {VBOXMANAGE} — `flux vm` roda NO HOST \
             Windows com o VirtualBox instalado; dentro da VM não faz sentido"
        );
        std::process::exit(1);
    }
    Command::new(VBOXMANAGE)
}

fn vbox(args: &[&str], teto: Duration) -> Result<Saida, String> {
    let mut cmd = vboxmanage();
    cmd.args(args);
    rodar_com_teto(cmd, &format!("VBoxManage {}", args.join(" ")), teto)
}

/// Comando de energia que precisa dar certo: exit != 0 vira erro com a causa.
fn vbox_ok(args: &[&str], teto: Duration) -> Result<(), String> {
    let saida = vbox(args, teto)?;
    if saida.sucesso() {
        return Ok(());
    }
    Err(format!(
        "VBoxManage {} falhou: {}",
        args.join(" "),
        causa_de(&saida)
    ))
}

fn estado_com(teto: Duration) -> Result<Estado, String> {
    let saida = vbox(&["showvminfo", VM_NOME, "--machinereadable"], teto)?;
    if !saida.sucesso() {
        return Err(format!("showvminfo {VM_NOME} falhou: {}", causa_de(&saida)));
    }
    Ok(estado_da_saida(&saida.stdout))
}

/// Estado atual da VM registrada. Erro com causa quando a VM nem existe
/// (nome mudou, VirtualBox reinstalado).
fn estado() -> Estado {
    estado_com(TETO_ESTADO).unwrap_or_else(|causa| falhar(causa))
}

fn falhar(causa: String) -> ! {
    eprintln!("erro: {causa}");
    std::process::exit(1)
}

/// A VM deixou de estar no ar? `Outro` conta como "ainda em movimento"
/// (`stopping` é a transição de um segundo entre o guest desligar e o
/// `poweroff`), então a espera segue até o estado assentar.
fn vm_parou(e: &Estado) -> bool {
    !matches!(e, Estado::NoAr | Estado::Outro(_))
}

/// Sonda o estado a cada segundo até `pronto` casar ou o `prazo` vencer.
/// Ok leva o estado que casou; Err, o último visto. A sonda respeita o prazo:
/// com o hipervisor sem responder, a espera acaba no teto, não depois dele.
fn esperar_estado(pronto: impl Fn(&Estado) -> bool, prazo: &Prazo) -> Result<Estado, Estado> {
    let mut ultimo = Estado::Outro("aguardando a primeira sonda".to_string());
    loop {
        let Some(espera) = prazo.restante() else {
            break;
        };
        thread::sleep(PASSO_ESPERA.min(espera));
        let Some(teto) = prazo.teto_de(TETO_ESTADO) else {
            break;
        };
        ultimo = estado_com(teto)
            .unwrap_or_else(|causa| Estado::Outro(format!("sem resposta do hipervisor: {causa}")));
        if pronto(&ultimo) {
            return Ok(ultimo);
        }
    }
    Err(ultimo)
}

/// `discardstate`: joga fora o estado salvo e deixa a VM em `poweroff`. É o
/// comando para `saved`, `aborted-saved` e `aborted` — `controlvm poweroff`
/// não cobre esses estados (exige VM rodando).
fn descartar_estado() -> Result<(), String> {
    vbox_ok(&["discardstate", VM_NOME], TETO_COMANDO)?;
    match estado() {
        Estado::Desligada => Ok(()),
        outro => Err(format!(
            "discardstate {VM_NOME} saiu limpo mas a VM ficou em {}",
            rotulo(&outro)
        )),
    }
}

/// `startvm` headless + espera o `running`. Restore quebrado no meio do
/// caminho deixa a VM em `aborted-saved`: aí descarta o estado e liga fria —
/// uma vez só, depois para de insistir.
fn ligar() -> Result<(), String> {
    for tentativa in 0..2 {
        if tentativa > 0 {
            eprintln!("{AVISO_SALVO_FALHO}");
            descartar_estado()?;
        }
        let startvm = vbox_ok(&["startvm", VM_NOME, "--type", "headless"], TETO_COMANDO);
        let visto = match &startvm {
            Ok(()) => esperar_estado(|e| e == &Estado::NoAr, &Prazo::de(TETO_BOOT_SECS)).err(),
            // startvm recusado: pode ser o restore quebrando, com a VM ainda
            // em `restoring` — dá 5 s para o estado assentar antes de decidir.
            Err(_) => Some(estado_assentado()),
        };
        match visto {
            None => return Ok(()),
            Some(Estado::SalvoFalho) if tentativa == 0 => continue,
            Some(ultimo) => {
                return Err(match &startvm {
                    Ok(()) => format!(
                        "startvm aceito mas a VM não ficou `running` em {TETO_BOOT_SECS} s — {} — \
                         confira `flux vm status`",
                        rotulo(&ultimo)
                    ),
                    Err(causa) => format!(
                        "{causa} — a VM ficou em {} — confira `flux vm status`",
                        rotulo(&ultimo)
                    ),
                });
            }
        }
    }
    Err(format!(
        "startvm aceito mas a VM não ficou `running` em {TETO_BOOT_SECS} s — \
         confira `flux vm status`"
    ))
}

/// Primeiro estado que não é transição, com 5 s de teto; vencido, o último visto.
fn estado_assentado() -> Estado {
    esperar_estado(|e| !matches!(e, Estado::Outro(_)), &Prazo::de(5))
        .unwrap_or_else(|ultimo| ultimo)
}

/// ACPI + espera o `poweroff` até o `prazo`. Ok leva quanto o guest demorou;
/// Err leva o motivo — corte seco nunca sai daqui, é decisão de quem roda.
fn desligar_graceful(prazo: &Prazo) -> Result<Duration, String> {
    let inicio = Instant::now();
    let Some(teto_acpi) = prazo.teto_de(TETO_COMANDO) else {
        return Err(format!(
            "o prazo de {TETO_GRACEFUL_SECS} s venceu antes de mandar ACPI — a VM segue ligada"
        ));
    };
    vbox_ok(&["controlvm", VM_NOME, "acpipowerbutton"], teto_acpi)?;
    match esperar_estado(vm_parou, prazo) {
        Ok(Estado::Desligada) => Ok(inicio.elapsed()),
        Ok(Estado::Abortada) => Err(
            "a VM abortou no meio do desligamento — o guest morreu sem fechar o disco".to_string(),
        ),
        Ok(estado @ (Estado::Salvo | Estado::SalvoFalho)) => Err(format!(
            "o hipervisor salvou o estado da VM antes dela desligar ({}) — \
             `flux vm start` resolve no próximo boot",
            rotulo(&estado)
        )),
        Err(estado) => Err(format!(
            "ACPI não concluiu em {TETO_GRACEFUL_SECS} s (último estado: {}) — guest \
             provavelmente wedged (ignora ACPI). Corte seco é o playbook de recovery e \
             pode corromper o disco: só com `flux vm stop --forcar`.",
            rotulo(&estado)
        )),
        Ok(estado) => Err(format!(
            "estado inesperado durante o desligamento: {}",
            rotulo(&estado)
        )),
    }
}

/// `flux vm start` — liga a VM em modo headless. Idempotente: já no ar é
/// sucesso (a task de autostart roda isto em todo logon). Com a VM no ar,
/// arma a sentinela que a desliga limpa antes de o Windows encerrar.
pub(crate) fn start() -> ! {
    match decisao_start(&estado()) {
        AcaoStart::JaNoAr => println!("VM {VM_NOME} já no ar — nada a fazer."),
        AcaoStart::Startvm => {
            if let Err(causa) = ligar() {
                falhar(causa);
            }
            anunciar_no_ar();
        }
        AcaoStart::DescartarEStartvm => {
            eprintln!("{AVISO_SALVO_FALHO}");
            if let Err(causa) = descartar_estado().and_then(|()| ligar()) {
                falhar(causa);
            }
            anunciar_no_ar();
        }
        AcaoStart::Recusar => falhar(recusa_start(&estado())),
    }
    sentinela::armar();
    std::process::exit(0)
}

/// `flux vm sentinela`: o residente que o `start` lança (ver `sentinela.rs`).
pub(crate) fn rodar_sentinela() -> ! {
    sentinela::rodar()
}

/// Só depois de um boot de verdade — para a VM que já estava ligada isto
/// seria mentira (ela pode ter horas de SSH respondendo).
fn anunciar_no_ar() {
    println!(
        "VM {VM_NOME} no ar. SSH responde em ~1 min; containers acordam \
         por request/lease (`flux up`) — não é preciso ligar nada à mão."
    );
}

fn recusa_start(estado: &Estado) -> String {
    format!(
        "VM {VM_NOME} em {} — não vou adivinhar. Transição (`saving`, `restoring`, \
         `starting`): aguarde e rode `flux vm status`. `paused`: retome no hipervisor. \
         VM travada: `flux vm stop --forcar` + `flux vm start`.",
        rotulo(estado)
    )
}

/// `flux vm stop [--forcar]` — graceful primeiro (ACPI); corte seco só com
/// `--forcar` (é o playbook de recovery quando o guest ignora ACPI, mas mata
/// sem flush). Desligar a VM derruba TUDO: containers, zcode-api, rádio.
pub(crate) fn stop(forcar: bool) -> ! {
    let atual = estado();
    match decisao_stop(&atual, forcar) {
        AcaoStop::JaDesligada => println!("VM {VM_NOME} já desligada — nada a fazer."),
        AcaoStop::Graceful => {
            println!(
                "Desligando a VM {VM_NOME} gracefully (ACPI) — containers, zcode-api e rádio caem junto."
            );
            match desligar_graceful(&Prazo::de(TETO_GRACEFUL_SECS)) {
                Ok(durou) => println!("VM {VM_NOME} desligada limpa (ACPI em {durou:.0?})."),
                Err(causa) => falhar(causa),
            }
        }
        AcaoStop::CorteSeco => {
            println!("CORTE SECO na VM {VM_NOME} (sem flush — recovery). Tudo dentro cai agora.");
            if let Err(causa) = vbox_ok(&["controlvm", VM_NOME, "poweroff"], TETO_COMANDO) {
                falhar(causa);
            }
            println!("VM {VM_NOME} desligada por corte seco.");
        }
        AcaoStop::DescartarEstado => {
            println!(
                "Descartando o estado salvo da VM {VM_NOME} — nada está rodando, só o arquivo de estado indo embora."
            );
            if let Err(causa) = descartar_estado() {
                falhar(causa);
            }
            println!("VM {VM_NOME}: estado salvo descartado (poweroff).");
        }
        AcaoStop::Recusar => falhar(format!(
            "a VM {VM_NOME} não está no ar ({}). Não há o que desligar por ACPI; \
             `flux vm stop --forcar` descarta o estado salvo.",
            rotulo(&atual)
        )),
    }
    std::process::exit(0)
}

/// `flux vm status` — estado no hipervisor, sem tocar em nada.
pub(crate) fn status() -> ! {
    println!("VM {VM_NOME}: {}", rotulo(&estado()));
    for linha in sentinela::linhas_status() {
        println!("{linha}");
    }
    println!("Autostart: task `FluxVMAutostart` (logon +90 s) chama `flux vm start`.");
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estado_interpreta_showvminfo() {
        assert_eq!(
            estado_da_saida("name=\"Flux\"\nVMState=\"running\"\nmemory=6644"),
            Estado::NoAr
        );
        assert_eq!(estado_da_saida("VMState=\"poweroff\""), Estado::Desligada);
        assert_eq!(
            estado_da_saida("VMState=\"paused\""),
            Estado::Outro("paused".to_string())
        );
        assert_eq!(
            estado_da_saida("sem estado aqui"),
            Estado::Outro("sem VMState na saída do VBoxManage".to_string())
        );
    }

    /// `saved` restaura; `aborted-saved` é o estado salvo que JÁ quebrou ao
    /// restaurar (22/11) — os dois não podem cair no mesmo balaio.
    #[test]
    fn estado_distingue_salvo_de_salvo_que_nao_restaura() {
        assert_eq!(classificar("saved"), Estado::Salvo);
        assert_eq!(classificar("aborted-saved"), Estado::SalvoFalho);
        assert_eq!(classificar("aborted"), Estado::Abortada);
        assert_eq!(
            classificar("restoring"),
            Estado::Outro("restoring".to_string())
        );
    }

    /// `start` se cura de `aborted-saved` sem perguntar (o autostart do logon
    /// não tem ninguém para perguntar) e segue restaurando o `saved` normal.
    #[test]
    fn start_descarta_so_o_estado_que_nao_restaura() {
        assert_eq!(
            decisao_start(&Estado::SalvoFalho),
            AcaoStart::DescartarEStartvm
        );
        assert_eq!(decisao_start(&Estado::Salvo), AcaoStart::Startvm);
        assert_eq!(decisao_start(&Estado::Desligada), AcaoStart::Startvm);
        assert_eq!(decisao_start(&Estado::Abortada), AcaoStart::Startvm);
        assert_eq!(decisao_start(&Estado::NoAr), AcaoStart::JaNoAr);
        assert_eq!(
            decisao_start(&Estado::Outro("saving".into())),
            AcaoStart::Recusar
        );
    }

    /// Estado salvo só vai embora com `--forcar`: sem a flag o stop recusa e
    /// orienta, em vez de mandar ACPI para uma VM que não está rodando.
    #[test]
    fn stop_so_descarta_estado_salvo_com_forcar() {
        for estado in [Estado::Salvo, Estado::SalvoFalho, Estado::Abortada] {
            assert_eq!(decisao_stop(&estado, true), AcaoStop::DescartarEstado);
            assert_eq!(decisao_stop(&estado, false), AcaoStop::Recusar);
        }
        assert_eq!(decisao_stop(&Estado::NoAr, false), AcaoStop::Graceful);
        assert_eq!(decisao_stop(&Estado::NoAr, true), AcaoStop::CorteSeco);
        assert_eq!(
            decisao_stop(&Estado::Desligada, true),
            AcaoStop::JaDesligada
        );
        assert_eq!(
            decisao_stop(&Estado::Desligada, false),
            AcaoStop::JaDesligada
        );
    }

    /// O VBoxManage reporta a falha do `startvm` no stdout: com stderr vazio a
    /// causa é o stdout, e nunca uma string vazia.
    #[test]
    fn causa_de_falha_nunca_e_vazia() {
        let so_stdout = Saida {
            codigo: Some(1),
            stdout: "VBoxManage.exe: error: Failed to start the virtual machine Flux.\n".into(),
            stderr: String::new(),
        };
        assert_eq!(
            causa_de(&so_stdout),
            "VBoxManage.exe: error: Failed to start the virtual machine Flux."
        );
        let ambos = Saida {
            codigo: Some(1),
            stdout: "irrelevante".into(),
            stderr: "erro de verdade\n".into(),
        };
        assert_eq!(causa_de(&ambos), "erro de verdade");
        let mudo = Saida {
            codigo: None,
            stdout: String::new(),
            stderr: String::new(),
        };
        assert_eq!(causa_de(&mudo), "exit None");
    }

    /// Prazo vencido não tem restante — é o que faz a espera parar no teto —
    /// e o teto de uma chamada interna nunca passa do que sobra.
    #[test]
    fn prazo_vencido_nao_tem_restante() {
        assert!(Prazo::de(0).restante().is_none());
        assert!(Prazo::de(0).teto_de(TETO_ESTADO).is_none());
        let longo = Prazo::de(60);
        let falta = longo
            .restante()
            .expect("prazo de 60 s não pode estar vencido");
        assert!(falta <= Duration::from_secs(60) && falta > Duration::from_secs(59));
        let curto = Prazo::de(3);
        let teto = curto
            .teto_de(TETO_COMANDO)
            .expect("prazo de 3 s não pode estar vencido");
        assert!(
            teto <= Duration::from_secs(3),
            "teto {teto:?} passou do restante"
        );
    }

    #[cfg(windows)]
    fn comando_rapido() -> Command {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "echo oi& echo falha 1>&2& exit /b 3"]);
        cmd
    }

    #[cfg(windows)]
    fn comando_lento() -> Command {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "ping -n 60 127.0.0.1"]);
        cmd
    }

    #[cfg(unix)]
    fn comando_rapido() -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo oi; echo falha >&2; exit 3"]);
        cmd
    }

    #[cfg(unix)]
    fn comando_lento() -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 60"]);
        cmd
    }

    /// A saída e o exit code chegam inteiros: leitor de pipe em thread não
    /// deixa o filho travar nem perde o fim da saída.
    #[test]
    fn comando_rapido_devolve_saida_e_exit_code() {
        let saida = rodar_com_teto(comando_rapido(), "rapido", Duration::from_secs(30))
            .expect("comando rápido não tem teto para estourar");
        assert_eq!(saida.codigo, Some(3), "exit code");
        assert!(
            saida.stdout.trim().ends_with("oi"),
            "stdout: {:?}",
            saida.stdout
        );
        assert_eq!(saida.stderr.trim(), "falha");
        assert!(!saida.sucesso());
    }

    /// Comando pendurado morre no teto: é o que impede um VBoxManage travado
    /// de pendurar o CLI (e o desligamento do Windows, pela sentinela).
    #[test]
    fn comando_lento_e_morto_no_teto() {
        let inicio = Instant::now();
        let erro = rodar_com_teto(comando_lento(), "lento", Duration::from_secs(1))
            .expect_err("comando pendurado tem que estourar o teto");
        assert!(erro.contains("não respondeu em 1 s"), "{erro}");
        assert!(
            inicio.elapsed() < Duration::from_secs(20),
            "o teto não foi respeitado: {:?}",
            inicio.elapsed()
        );
    }

    #[test]
    fn comando_inexistente_vira_erro_com_causa() {
        let erro = rodar_com_teto(
            Command::new("flux-nao-existe-9999"),
            "fantasma",
            Duration::from_secs(5),
        )
        .expect_err("programa inexistente não lança");
        assert!(erro.contains("fantasma não lançado"), "{erro}");
    }
}
