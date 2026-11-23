//! Sentinela do desligamento do host: processo residente na sessão do usuário
//! que, quando o Windows vai desligar ou reiniciar, desliga a VM limpa (ACPI)
//! ANTES de deixar o Windows seguir. O `flux vm start` arma; ela morre junto
//! com a sessão.
//!
//! Por que existe: sem ela o frontend headless do VirtualBox salva o estado da
//! VM ao encerrar a sessão — e o restore dessa VM falha no 7.2.x (ver
//! `mod.rs`). O VirtualBox só age no `WM_ENDSESSION`, que o Windows manda
//! DEPOIS que todos responderam ao `WM_QUERYENDSESSION`. A sentinela segura
//! essa primeira fase com a VM desligando; quando a segunda chega, o processo
//! da VM já saiu e não há estado para salvar.
//!
//! O desligamento do PC nunca pode depender da boa vontade da sentinela:
//! - nunca cancela: devolve TRUE em qualquer situação;
//! - sem VM no ar, libera em um segundo;
//! - qualquer erro libera na hora e fica no log;
//! - teto duro: devolve TRUE no máximo em `TETO_HANDLER_SECS`.
//!
//! Pré-requisito: a policy `AllowBlockingAppsAtShutdown=1`. Sem ela o Windows
//! encerra app sem janela visível que não responde em 5 s (doc da Microsoft,
//! "Shutdown Changes for Windows Vista") e a sentinela morreria antes da VM
//! desligar. Quem seta é a pessoa, em terminal admin — o comando aparece no
//! `flux vm status`.

#[cfg(any(windows, test))]
use super::Estado;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(any(windows, test))]
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::process::{Command, Stdio};
#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
#[cfg(windows)]
use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CreateMutexW;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_NOCLOSE, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GetMessageW, GetWindowThreadProcessId, MSG, PostQuitMessage, RegisterClassW, UnregisterClassW,
    WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
};

/// Classe da janela oculta: é por ela que o `armar` sabe que já existe uma
/// sentinela viva.
#[cfg(windows)]
const CLASSE: &str = "FluxVMSentinela";
/// Mutex da sessão: segunda instância sai sem fazer nada.
#[cfg(windows)]
const MUTEX: &str = "Local\\FluxVMSentinela";
/// Motivo que o Windows mostra na tela de "app impedindo o desligamento".
#[cfg(windows)]
const MOTIVO: &str = "Desligando a VM Flux antes do computador";
/// Chave e valor da policy, como na doc da Microsoft (ADMX_Winsrv).
#[cfg(any(windows, test))]
const SUBCHAVE_POLICY: &str = "SOFTWARE\\Policies\\Microsoft\\Windows\\System";
#[cfg(any(windows, test))]
const VALOR_POLICY: &str = "AllowBlockingAppsAtShutdown";
/// O mesmo teto do `flux vm stop`: depois dele a sentinela libera o Windows
/// do jeito que a VM estiver.
#[cfg(windows)]
const TETO_HANDLER_SECS: u64 = super::TETO_GRACEFUL_SECS;
/// Acima disso o log recomeça do zero.
#[cfg(windows)]
const TETO_LOG: u64 = 1024 * 1024;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;
#[cfg(windows)]
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// O que a sentinela faz quando o Windows pede para encerrar a sessão.
#[derive(Debug, PartialEq)]
#[cfg(any(windows, test))]
enum AcaoSentinela {
    /// Não há VM no ar: nada a fazer antes de liberar o Windows.
    DeixarPassar,
    /// Há VM no ar: ACPI e esperar o `poweroff` até o teto.
    Desligar,
}

#[cfg(any(windows, test))]
fn acao_sentinela(estado: &Estado) -> AcaoSentinela {
    match estado {
        Estado::NoAr => AcaoSentinela::Desligar,
        _ => AcaoSentinela::DeixarPassar,
    }
}

/// Situação da policy `AllowBlockingAppsAtShutdown` na máquina.
#[derive(Debug, PartialEq)]
#[cfg(any(windows, test))]
enum Politica {
    Presente,
    Ausente,
    Ilegivel(u32),
}

/// `status` é o retorno do `RegGetValueW`; `valor`, o DWORD lido.
#[cfg(any(windows, test))]
fn politica_de(status: u32, valor: u32) -> Politica {
    match status {
        0 if valor == 1 => Politica::Presente,
        // 2 e 3: valor ou chave não existe — nunca foi configurada.
        0 | 2 | 3 => Politica::Ausente,
        outro => Politica::Ilegivel(outro),
    }
}

#[cfg(any(windows, test))]
fn linha_da_politica(politica: &Politica) -> String {
    match politica {
        Politica::Presente => "Policy AllowBlockingAppsAtShutdown: presente — o Windows deixa a \
                               sentinela segurar o desligamento."
            .to_string(),
        Politica::Ausente => format!(
            "Policy AllowBlockingAppsAtShutdown: AUSENTE — sem ela o Windows encerra a \
             sentinela aos 5 s, antes da VM desligar. Terminal admin: reg add \
             \"HKLM\\{SUBCHAVE_POLICY}\" /v {VALOR_POLICY} /t REG_DWORD /d 1 /f"
        ),
        Politica::Ilegivel(erro) => format!(
            "Policy AllowBlockingAppsAtShutdown: ilegível (erro {erro}) — confira \
             HKLM\\{SUBCHAVE_POLICY}"
        ),
    }
}

#[cfg(any(windows, test))]
fn linha_da_sentinela(pid: Option<u32>) -> String {
    match pid {
        Some(pid) => format!(
            "Sentinela de desligamento: armada (pid {pid}) — ao desligar ou reiniciar o \
             Windows, a VM é desligada limpa antes."
        ),
        None => "Sentinela de desligamento: DESARMADA — `flux vm start` arma.".to_string(),
    }
}

/// `%USERPROFILE%\.flux` — onde o CLI já guarda config e binários.
#[cfg(windows)]
fn pasta_flux() -> Result<PathBuf, String> {
    let home =
        std::env::var_os("USERPROFILE").ok_or("env USERPROFILE ausente — onde fica o .flux?")?;
    Ok(PathBuf::from(home).join(".flux"))
}

#[cfg(windows)]
fn caminho_do_log() -> PathBuf {
    pasta_flux()
        .map(|pasta| pasta.join("vm-sentinela.log"))
        .unwrap_or_else(|_| PathBuf::from("vm-sentinela.log"))
}

/// Uma linha no log da sentinela, com hora local. Acima do teto o log recomeça
/// do zero, para não crescer sem limite num processo que vive a sessão inteira.
#[cfg(any(windows, test))]
fn logar_em(caminho: &Path, teto: u64, linha: &str) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::{Seek, SeekFrom, Write};

    // Escrita com seek no fim, não em modo append: no Windows o `set_len` é
    // recusado num arquivo aberto só para acrescentar.
    let mut arquivo = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(caminho)?;
    if arquivo.metadata()?.len() > teto {
        arquivo.set_len(0)?;
    }
    arquivo.seek(SeekFrom::End(0))?;
    writeln!(
        arquivo,
        "[{}] {linha}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    )
}

/// Os dois arquivos têm o mesmo conteúdo? Destino inexistente = não.
#[cfg(any(windows, test))]
fn mesma_conteudo(origem: &Path, destino: &Path) -> Result<bool, String> {
    use sha2::{Digest, Sha256};

    let digerir = |caminho: &Path| -> Result<[u8; 32], String> {
        let mut arquivo = std::fs::File::open(caminho)
            .map_err(|e| format!("abrir {} para comparar: {e}", caminho.display()))?;
        let mut digestor = Sha256::new();
        std::io::copy(&mut arquivo, &mut digestor)
            .map_err(|e| format!("ler {}: {e}", caminho.display()))?;
        Ok(digestor.finalize().into())
    };
    let Ok(meta_destino) = std::fs::metadata(destino) else {
        return Ok(false);
    };
    let meta_origem =
        std::fs::metadata(origem).map_err(|e| format!("metadados de {}: {e}", origem.display()))?;
    if meta_destino.len() != meta_origem.len() {
        return Ok(false);
    }
    Ok(digerir(origem)? == digerir(destino)?)
}

// ---------------------------------------------------------------- Windows

/// Linhas do `flux vm status` sobre a proteção de desligamento.
#[cfg(windows)]
pub(super) fn linhas_status() -> Vec<String> {
    vec![
        linha_da_sentinela(pid_da_sentinela()),
        linha_da_politica(&politica_presente()),
        format!("Log da sentinela: {}", caminho_do_log().display()),
    ]
}

/// Garante que há uma sentinela viva e imprime o que aconteceu. Erro NUNCA
/// derruba o `start`: a VM já está no ar e o `start` se cura sozinho no
/// próximo logon.
#[cfg(windows)]
pub(super) fn armar() {
    match pid_da_sentinela().map_or_else(armar_agora, Ok) {
        Ok(pid) => println!("{}", linha_da_sentinela(Some(pid))),
        Err(causa) => eprintln!(
            "aviso: sentinela de desligamento NÃO armada — {causa}. Sem ela o Windows salva o \
             estado da VM ao desligar, e o `flux vm start` descarta esse estado no próximo logon."
        ),
    }
    if let politica @ (Politica::Ausente | Politica::Ilegivel(_)) = politica_presente() {
        eprintln!("aviso: {}", linha_da_politica(&politica));
    }
}

#[cfg(windows)]
fn armar_agora() -> Result<u32, String> {
    let exe = binario_residente()?;
    let mut cmd = Command::new(&exe);
    cmd.args(["vm", "sentinela"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // DETACHED_PROCESS: sem console, para o Windows não tratar a sentinela
    // como app de console no desligamento. CREATE_NEW_PROCESS_GROUP: fora do
    // grupo do chamador (um Ctrl-C no terminal não a derruba).
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    cmd.spawn()
        .map_err(|e| format!("lançar {}: {e}", exe.display()))?;
    // A janela é a prova de vida: aparece em ~100 ms.
    let prazo = super::Prazo::de(5);
    while let Some(espera) = prazo.restante() {
        if let Some(pid) = pid_da_sentinela() {
            return Ok(pid);
        }
        std::thread::sleep(Duration::from_millis(100).min(espera));
    }
    Err(format!(
        "a sentinela não abriu a janela em 5 s — veja {}",
        caminho_do_log().display()
    ))
}

/// Copia o próprio executável para `%USERPROFILE%\.flux\bin\flux-sentinela.exe`
/// (quando o conteúdo difere) e devolve o caminho. A sentinela NUNCA roda de
/// `target\release`: processo em execução trava o .exe e o próximo
/// `cargo build --release` morre — a armadilha que já pegou o watch.
#[cfg(windows)]
fn binario_residente() -> Result<PathBuf, String> {
    let origem =
        std::env::current_exe().map_err(|e| format!("caminho do próprio executável: {e}"))?;
    let destino = pasta_flux()?.join("bin").join("flux-sentinela.exe");
    if mesma_conteudo(&origem, &destino)? {
        return Ok(destino);
    }
    std::fs::copy(&origem, &destino).map_err(|e| {
        format!(
            "copiar {} para {}: {e}",
            origem.display(),
            destino.display()
        )
    })?;
    Ok(destino)
}

/// Pid da sentinela viva, ou None. A janela oculta é o sinal de vida.
#[cfg(windows)]
fn pid_da_sentinela() -> Option<u32> {
    let classe = largo(CLASSE);
    let mut pid = 0u32;
    // SAFETY: classe terminada em nulo; sem nome de janela.
    let hwnd = unsafe { FindWindowW(classe.as_ptr(), std::ptr::null()) };
    if hwnd.is_null() {
        return None;
    }
    // SAFETY: janela devolvida pelo FindWindowW; `pid` é um u32 válido.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (pid != 0).then_some(pid)
}

#[cfg(windows)]
fn politica_presente() -> Politica {
    let subchave = largo(SUBCHAVE_POLICY);
    let valor = largo(VALOR_POLICY);
    let mut dado: u32 = 0;
    let mut tamanho = std::mem::size_of::<u32>() as u32;
    // SAFETY: as duas strings têm o terminador nulo (`largo`) e vivem pela
    // chamada; o buffer tem o tamanho declarado em `tamanho`.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subchave.as_ptr(),
            valor.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut dado as *mut u32).cast(),
            &mut tamanho,
        )
    };
    politica_de(status, dado)
}

#[cfg(windows)]
fn logar(linha: &str) {
    if let Err(e) = logar_em(&caminho_do_log(), TETO_LOG, linha) {
        eprintln!("sentinela: não gravou no log ({e}): {linha}");
    }
}

/// O residente. Existe enquanto a sessão existir.
#[cfg(windows)]
pub(crate) fn rodar() -> ! {
    match residir() {
        Ok(()) => std::process::exit(0),
        Err(causa) => {
            logar(&format!("encerrada com erro: {causa}"));
            std::process::exit(1)
        }
    }
}

/// Mutex de instância única + janela oculta + loop de mensagens. Volta quando
/// a sessão encerra (`PostQuitMessage`) ou se o Windows recusar a janela.
#[cfg(windows)]
fn residir() -> Result<(), String> {
    let Some(_mutex) = unica_instancia()? else {
        logar("outra sentinela já vive nesta sessão — esta saindo");
        return Ok(());
    };
    let classe = largo(CLASSE);
    // SAFETY: handle do próprio módulo (argumento nulo), sempre válido.
    let instancia = unsafe { GetModuleHandleW(std::ptr::null()) };
    let registro = WNDCLASSW {
        style: CS_NOCLOSE,
        lpfnWndProc: Some(procedimento),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instancia,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: classe.as_ptr(),
    };
    // SAFETY: `registro` preenchido e `classe` vivo pela chamada.
    let atom = unsafe { RegisterClassW(&registro) };
    if atom == 0 {
        return Err(format!(
            "RegisterClassW falhou (erro {})",
            // SAFETY: último erro da própria thread.
            unsafe { GetLastError() }
        ));
    }
    // Janela top-level OCULTA (sem WS_VISIBLE): existe só para receber o
    // WM_QUERYENDSESSION — mesma forma do frontend headless do VirtualBox.
    // Título é string mesmo: átomo só vale para o nome da CLASSE.
    let titulo = largo(MOTIVO);
    // SAFETY: átomo devolvido pelo RegisterClassW; o resto é nulo ou zero.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            atom as usize as _,
            titulo.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instancia,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return Err(format!(
            "CreateWindowExW falhou (erro {})",
            // SAFETY: último erro da própria thread.
            unsafe { GetLastError() }
        ));
    }
    logar("armada: aguardando o Windows pedir para encerrar a sessão");
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` é um MSG válido; sem filtro de mensagens.
        let lido = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if lido > 0 {
            // SAFETY: mensagem recém-preenchida por GetMessageW.
            unsafe { DispatchMessageW(&msg) };
        } else if lido == 0 {
            break;
        } else {
            return Err(format!(
                "GetMessageW falhou (erro {})",
                // SAFETY: último erro da própria thread.
                unsafe { GetLastError() }
            ));
        }
    }
    // SAFETY: janela e classe criadas acima, pela mesma thread.
    unsafe {
        DestroyWindow(hwnd);
        UnregisterClassW(atom as usize as _, instancia);
    }
    Ok(())
}

/// Mutex nomeado da sessão. None = já existe uma sentinela viva.
#[cfg(windows)]
fn unica_instancia() -> Result<Option<HANDLE>, String> {
    let nome = largo(MUTEX);
    // SAFETY: sem atributos de segurança; nome terminado em nulo.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, nome.as_ptr()) };
    if handle.is_null() {
        return Err(format!(
            "CreateMutexW falhou (erro {})",
            // SAFETY: último erro da própria thread.
            unsafe { GetLastError() }
        ));
    }
    // SAFETY: último erro da própria thread.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: handle válido devolvido por CreateMutexW.
        unsafe { CloseHandle(handle) };
        return Ok(None);
    }
    Ok(Some(handle))
}

#[cfg(windows)]
fn largo(texto: &str) -> Vec<u16> {
    texto.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe extern "system" fn procedimento(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // A primeira fase do desligamento. Bloquear aqui é o mecanismo: o
        // Windows só manda o WM_ENDSESSION (onde o VirtualBox salvaria o
        // estado da VM) quando TODOS responderem a esta mensagem.
        WM_QUERYENDSESSION => {
            ao_pedir_para_encerrar(hwnd, lparam);
            1
        }
        WM_ENDSESSION => {
            if wparam != 0 {
                logar("sessão encerrando: sentinela saindo");
                // SAFETY: encerra o loop de mensagens desta thread.
                unsafe { PostQuitMessage(0) };
            }
            1
        }
        // Janela oculta: um fechar perdido não pode desarmar a proteção.
        WM_CLOSE => 0,
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(windows)]
fn ao_pedir_para_encerrar(hwnd: HWND, lparam: LPARAM) {
    let motivo = largo(MOTIVO);
    // SAFETY: chamada na thread da janela (o wndproc), string com terminador.
    unsafe { ShutdownBlockReasonCreate(hwnd, motivo.as_ptr()) };
    let linha = match desligar_antes_do_windows(lparam) {
        Ok(linha) => linha,
        Err(causa) => causa,
    };
    // SAFETY: idem.
    unsafe { ShutdownBlockReasonDestroy(hwnd) };
    logar(&linha);
}

/// O trabalho da sentinela, sem Win32: é esta função que segura o
/// `WM_QUERYENDSESSION` enquanto a VM desliga. Ok e Err são a linha do log.
#[cfg(windows)]
fn desligar_antes_do_windows(lparam: LPARAM) -> Result<String, String> {
    logar(&format!(
        "Windows pedindo para encerrar a sessão (lParam=0x{lparam:08x})"
    ));
    let prazo = super::Prazo::de(TETO_HANDLER_SECS);
    let Some(teto) = prazo.teto_de(super::TETO_ESTADO) else {
        return Err("teto vencido antes de consultar a VM — liberando o Windows".to_string());
    };
    let estado = super::estado_com(teto).map_err(|causa| {
        format!("sem estado da VM ({causa}) — liberando o Windows sem tocar nela")
    })?;
    match acao_sentinela(&estado) {
        AcaoSentinela::DeixarPassar => Ok(format!(
            "VM {} — nada a desligar, liberando o Windows",
            super::rotulo(&estado)
        )),
        AcaoSentinela::Desligar => {
            logar("VM no ar: mandando ACPI e esperando o poweroff");
            match super::desligar_graceful(&prazo) {
                Ok(durou) => Ok(format!(
                    "VM desligada limpa ({durou:.0?}) — liberando o Windows"
                )),
                Err(causa) => Err(format!(
                    "{causa} — liberando o Windows com a VM nesse estado"
                )),
            }
        }
    }
}

// ---------------------------------------------------- fora do Windows

#[cfg(not(windows))]
pub(super) fn linhas_status() -> Vec<String> {
    vec!["Sentinela de desligamento: só existe no host Windows.".to_string()]
}

#[cfg(not(windows))]
pub(super) fn armar() {
    eprintln!("aviso: a sentinela de desligamento só existe no host Windows.");
}

#[cfg(not(windows))]
pub(crate) fn rodar() -> ! {
    eprintln!(
        "erro: `flux vm sentinela` é interno do `flux vm start` e só existe no host Windows."
    );
    std::process::exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Só há o que fazer com a VM no ar; desligada, com estado salvo ou em
    /// transição, o Windows é liberado na hora.
    #[test]
    fn acao_da_sentinela_so_desliga_com_vm_no_ar() {
        assert_eq!(acao_sentinela(&Estado::NoAr), AcaoSentinela::Desligar);
        for estado in [
            Estado::Desligada,
            Estado::Salvo,
            Estado::SalvoFalho,
            Estado::Abortada,
            Estado::Outro("saving".into()),
        ] {
            assert_eq!(
                acao_sentinela(&estado),
                AcaoSentinela::DeixarPassar,
                "{estado:?}"
            );
        }
    }

    /// Policy: 1 é presente; 0 ou ausente do registro é ausente; outro erro é
    /// ilegível — nunca presente por otimismo.
    #[test]
    fn politica_lida_do_registro() {
        assert_eq!(politica_de(0, 1), Politica::Presente);
        assert_eq!(politica_de(0, 0), Politica::Ausente);
        assert_eq!(politica_de(2, 0), Politica::Ausente);
        assert_eq!(politica_de(3, 0), Politica::Ausente);
        assert_eq!(politica_de(5, 1), Politica::Ilegivel(5));
    }

    /// Quem lê o status sem a policy vê o comando; desarmada, vê como armar.
    #[test]
    fn linhas_do_status_dizem_o_que_fazer() {
        let ausente = linha_da_politica(&Politica::Ausente);
        assert!(
            ausente.contains("reg add") && ausente.contains(VALOR_POLICY),
            "{ausente}"
        );
        assert!(linha_da_politica(&Politica::Presente).contains("presente"));
        let armada = linha_da_sentinela(Some(4242));
        assert!(
            armada.contains("pid 4242") && armada.contains("armada"),
            "{armada}"
        );
        let desarmada = linha_da_sentinela(None);
        assert!(
            desarmada.contains("DESARMADA") && desarmada.contains("`flux vm start`"),
            "{desarmada}"
        );
    }

    /// O log não cresce sem limite: acima do teto recomeça do zero.
    #[test]
    fn log_recomeca_acima_do_teto() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let caminho = tmp.path().join("vm-sentinela.log");
        for _ in 0..40 {
            logar_em(
                &caminho,
                300,
                "linha de teste com um texto razoavelmente longo",
            )
            .expect("gravar no log");
        }
        let tamanho = std::fs::metadata(&caminho).expect("log existe").len();
        assert!(
            tamanho < 400,
            "log não voltou a crescer do zero: {tamanho} bytes"
        );
        let conteudo = std::fs::read_to_string(&caminho).expect("ler o log");
        assert!(conteudo.starts_with('[') && conteudo.contains("linha de teste"));
    }

    /// A cópia do binário só é refeita quando o conteúdo muda.
    #[test]
    fn mesma_conteudo_compara_bytes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let a = tmp.path().join("a.exe");
        let b = tmp.path().join("b.exe");
        let c = tmp.path().join("c.exe");
        std::fs::write(&a, [7u8; 4096]).expect("a");
        std::fs::write(&b, [7u8; 4096]).expect("b");
        assert!(mesma_conteudo(&a, &b).expect("iguais"));
        assert!(!mesma_conteudo(&a, &c).expect("destino inexistente"));
        std::fs::write(&c, [7u8; 4095]).expect("c menor");
        assert!(!mesma_conteudo(&a, &c).expect("tamanhos diferentes"));
        std::fs::write(&c, [9u8; 4096]).expect("c com outro byte");
        assert!(!mesma_conteudo(&a, &c).expect("mesmo tamanho, bytes diferentes"));
    }
}
