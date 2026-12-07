use crate::store::Result;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

pub struct Recording {
    process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

const PROGRAM: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
  Add-Type -AssemblyName System.Speech
  $recognizer = [System.Speech.Recognition.SpeechRecognitionEngine]::InstalledRecognizers() | Where-Object { $_.Culture.TwoLetterISOLanguageName -eq 'zh' } | Select-Object -First 1
  if ($null -eq $recognizer) { [Console]::WriteLine('no-zh'); exit 2 }
  $engine = [System.Speech.Recognition.SpeechRecognitionEngine]::new($recognizer)
  $engine.LoadGrammar([System.Speech.Recognition.DictationGrammar]::new())
  $engine.SetInputToDefaultAudioDevice()
  $capture = Register-ObjectEvent -InputObject $engine -EventName SpeechRecognized -SourceIdentifier transcript
  $finished = Register-ObjectEvent -InputObject $engine -EventName RecognizeCompleted -SourceIdentifier finished
  $engine.RecognizeAsync([System.Speech.Recognition.RecognizeMode]::Multiple)
  [Console]::WriteLine('ready')
  $command = [Console]::ReadLine()
  if ($command -eq 'finish') {
    $engine.RecognizeAsyncStop()
    $null = Wait-Event -SourceIdentifier finished -Timeout 4
    $parts = @(Get-Event -SourceIdentifier transcript | ForEach-Object { $_.SourceEventArgs.Result.Text })
    [Console]::WriteLine(($parts -join ''))
  } else {
    $engine.RecognizeAsyncCancel()
  }
  $engine.Dispose()
} catch {
  [Console]::WriteLine('speech-error')
  exit 3
}
"#;

impl Recording {
    pub async fn start() -> Result<Self> {
        let system = std::env::var_os("SystemRoot").ok_or("Windows 系统目录不可用")?;
        let powershell =
            std::path::PathBuf::from(system).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut command = Command::new(powershell);
        command
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                PROGRAM,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x08000000);
        let mut process = command
            .spawn()
            .map_err(|_| "无法启动 Windows 本地语音识别")?;
        let input = process.stdin.take().ok_or("本地识别进程输入不可用")?;
        let mut output =
            BufReader::new(process.stdout.take().ok_or("本地识别进程输出不可用")?).lines();
        let status = tokio::time::timeout(Duration::from_secs(8), output.next_line())
            .await
            .map_err(|_| "本地语音识别启动超时")?;
        match status.ok().flatten().as_deref() {
            Some("ready") => Ok(Self {
                process,
                input,
                output,
            }),
            Some("no-zh") => Err("Windows 缺少可用的中文离线语音识别器".into()),
            _ => Err("无法启动语音录入，请检查麦克风、隐私权限和中文语音组件".into()),
        }
    }

    pub async fn finish(mut self) -> Result<String> {
        self.input
            .write_all(b"finish\n")
            .await
            .map_err(|_| "录音已结束")?;
        let result = tokio::time::timeout(Duration::from_secs(7), self.output.next_line())
            .await
            .map_err(|_| "语音转写超时")?;
        let _ = tokio::time::timeout(Duration::from_secs(1), self.process.wait()).await;
        result
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty() && s != "speech-error")
            .ok_or_else(|| "没有识别到可回填的语音，请重试".into())
    }
}
