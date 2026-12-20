<div align="center">
  <img src="assets/icon.png" alt="Ícone do mediaopti" width="84" height="84" />
  <h1>mediaopti</h1>
  <p><strong>Reduza bibliotecas de mídia com um milhão de arquivos sem confiar cegamente em nenhum codificador: cada substituição é verificada e segura contra quedas, e o original vai para a Lixeira.</strong></p>

  <p>
    <a href="https://github.com/Guilherme-Weber/mediaopti/releases/latest"><img src="https://img.shields.io/github/v/release/Guilherme-Weber/mediaopti?style=flat-square" alt="Última versão" /></a>
    <a href="https://github.com/Guilherme-Weber/mediaopti/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Guilherme-Weber/mediaopti/ci.yml?branch=main&style=flat-square&label=CI" alt="Status da CI" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/Guilherme-Weber/mediaopti?style=flat-square" alt="Licença MIT" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/rust-1.100-orange?style=flat-square" alt="Rust 1.100" />
  </p>

  <p>
    <a href="README.md">English</a> · <strong>Português (Brasil)</strong>
  </p>
</div>

<p align="center">
  <img src="docs/images/queue.png" alt="Tela Queue do mediaopti mostrando 26 arquivos organizados entre Vídeos, Áudio, Documentos e Imagens na ordem de processamento" width="100%" />
</p>

O `mediaopti` é um aplicativo desktop para Windows escrito em Rust e Slint para compactar bibliotecas grandes de vídeos, imagens, áudios e documentos. Ele orquestra FFmpeg (NVENC ou x264), oxipng, ECT, pingo, beeim, jpegtran, jpegli, gifsicle, FLAC, OptiVorbis, qpdf, MuPDF e 7-Zip em uma única fila por estágios, substituindo um arquivo apenas quando o resultado é menor e passa pela verificação.

Etapas sem perdas precisam decodificar pixels ou amostras de áudio idênticos. Imagens com perdas precisam atingir piso medido de SSIMULACRA2 93 por padrão (ou 85 e 80, se escolhidos). Vídeos recodificados precisam preservar todas as faixas de áudio, legendas, anexos, capas, capítulos, tags do contêiner e metadados HDR10, e qualquer tentativa mais forte quando o primeiro encode não reduz o tamanho precisa manter VMAF em 93 ou mais. **Estado:** estável, mantido com correções de bugs e atualizações de ferramentas.

<details>
<summary><strong>Mais capturas de tela: página Settings</strong></summary>

<p><strong>Página Settings</strong>, parte de baixo: qualidade dos PDFs, as conversões sem perdas (ligadas por padrão), a conversão opcional de RAR para 7z (desligada por padrão), o destino dos originais substituídos e as pastas de trabalho. Acima ficam as chaves por tipo de mídia, o codificador NVENC/x264, o piso de VMAF para novas tentativas, o limite de GIFs animados e os níveis de SSIMULACRA2 para imagens.</p>
<p><img src="docs/images/settings.png" alt="Página Settings do mediaopti" width="100%" /></p>

</details>

## Por que o mediaopti

Otimizadores de imagem, compressores em lote e transcodificadores de vídeo cobrem cada um apenas uma parte da biblioteca. O `mediaopti` trata a biblioteca inteira como unidade de trabalho e nunca aceita o código de saída de uma ferramenta sem conferência:

| Capacidade | `mediaopti` | Pinga / pingo | FileOptimizer | HandBrake / Tdarr |
| --- | --- | --- | --- | --- |
| Tipos de mídia em uma fila por estágios | Vídeos, imagens, áudio e documentos | Imagens (PNG, JPEG, WebP) | Vários formatos (incl. EXE, 7Z, GZ) | Apenas vídeos |
| Verificação sem perdas (pixels / áudio) | Sim (PNG linha a linha, áudio decodificado, CRCs de ZIP) | Não | Não | Não |
| Piso perceptivo medido | Sim (SSIMULACRA2 ≥ 93/85/80; VMAF ≥ 93/95) | Controle de qualidade sem piso | Padrão sem perdas | Manual / plugin |
| Preserva EXIF, HDR10, gain maps e trailers | Sim (por padrão; restaura trailer SEF de metadados Samsung) | Remove por padrão | Remove por padrão | Configurável (vídeo) |
| Substituição segura com journal + ADS | Sim (journal durável + Lixeira ou pasta de backup) | Sobrescrita direta | Direta / Lixeira | Direta / temporário |
| Histórico por hash de conteúdo | Sim (SHA-256 de caminho + BLAKE2b-128; fila de 1M) | Não | Não | Banco no Tdarr / não no HandBrake |

### Quando usar outra ferramenta

- **[Pinga](https://css-ig.net/pinga) ou [pingo](https://css-ig.net/pingo):** você só otimiza PNG e JPEG, ou quer converter para WebP. O `mediaopti` usa o pingo internamente e nunca converte imagens para WebP, AVIF ou JPEG XL ([ADR 0005](docs/adr/0005-no-new-picture-formats.md)).
- **[FileOptimizer](https://nikkhokkho.sourceforge.io/?page=FileOptimizer):** você precisa compactar formatos que o `mediaopti` ignora de propósito, como executáveis (EXE, DLL) ou arquivos 7Z e GZ.
- **[HandBrake](https://handbrake.fr):** você quer ajustar cada encode de vídeo manualmente, ou precisa rodar em macOS ou Linux.
- **[Tdarr](https://github.com/HaveAGitGat/Tdarr):** você transcodifica em várias máquinas ou em Docker com fluxos próprios de plugins.

## Resultados medidos e segurança

Os números abaixo vêm de corpora públicos e arquivos reais no Windows 11 x64 (Ryzen 7 5700X3D, RTX 5070 Ti, SSDs NVMe) com configurações padrão. Tabelas completas, comparativos contra pingo 1.29 rc3 e FileOptimizer 18.10 e o manifesto SHA-256 do corpus estão em [docs/benchmarks.md](docs/benchmarks.md).

- **Vídeos (AV1 NVENC 10 bits):** 10 originais H.264 da NASA reduziram `81,7%` (2.203,8 MB para 404,0 MB em 110 s) com VMAF mediano de `95,5` (faixa `92,8–97,5`); 3 filmes da Blender reduziram `53,2%` com VMAF entre `95,8` e `96,5`; 6 filmes do Internet Archive (AVI DivX, Theora, MPEG-2) reduziram `58,2%` com VMAF entre `87,9` e `92,9`.
- **GIFs animados:** 15 GIFs da Wikimedia Commons reduziram `89,3%` (10 acima de 1 MB viraram MP4 AV1 com mesma contagem e duração de quadros, VMAF mediano `96,1`).
- **Imagens preservando metadados:** 40 PNGs da Wikimedia Commons reduziram `20,8%` (SSIMULACRA2 mínimo `92,9`, mediano `100`); 24 PNGs do conjunto Kodak reduziram `36,9%` (mínimo `92,9`, mediano `93,3`). Em 40 fotos de celular, o `mediaopti` preservou todo EXIF e todos os 15 gain maps Ultra HDR (removidos por pingo e FileOptimizer) e reduziu 8 fotos de celular Samsung em `7,2%` recolocando o trailer SEF de metadados byte a byte. Em 71 fotos originais de câmera de cerca de 40 fabricantes, os dados da imagem ficaram do mesmo tamanho que a saída sem perdas do pingo e do FileOptimizer; a economia maior deles vem dos metadados e das prévias Multi-Picture que eles removem.
- **Substituição segura e proteção contra raiz de disco:** cada troca grava e descarrega o candidato em disco, copia Alternate Data Streams do Windows (como Mark of the Web), registra uma entrada durável em `pending-replacements.txt` e envia o original para a Lixeira ou uma pasta de backup espelhada. `--start` nunca inicia sozinho na raiz de um disco (`C:\`, `\`), e **Iniciar** pede confirmação antes de processar um disco inteiro.
- **Builds verificados:** 210 testes ativos (incluindo testes de ponta a ponta com FFmpeg, NVENC e ferramentas de imagem, onde qualquer ferramenta ausente falha com `MEDIAOPTI_REQUIRE_TOOLS=1`), 15 testes opt-in de hardware/benchmark, Clippy com `-D warnings` e `cargo audit` a cada push e release.

## Instalação

1. Baixe `mediaopti-<version>-win64.zip` em [GitHub Releases](https://github.com/Guilherme-Weber/mediaopti/releases/latest), extraia em qualquer pasta e execute `mediaopti.exe`.
2. Na primeira execução, o `mediaopti` baixa `pingo` e `beeim` do site do autor (`css-ig.net`) para `%APPDATA%\mediaopti\tools`, pois a licença deles proíbe empacotá-los. Todas as outras ferramentas já vêm no zip.
3. Atualizações futuras rodam no próprio app em **About > Update and restart**, conferindo o SHA-256 do zip contra o digest publicado no GitHub e trocando os arquivos do programa de forma atômica, preservando configurações e histórico.

> [!NOTE]
> `mediaopti.exe` não possui certificado Authenticode, então o Windows SmartScreen pode exibir aviso de editor desconhecido na primeira execução.

<details>
<summary><strong>Verificar o download antes de executar</strong></summary>

Cada versão depois da 3.6.3 é gerada a partir do commit da sua tag por um workflow público do
GitHub Actions e vem com um arquivo `.sha256` e um atestado de procedência.

```powershell
# Compare o SHA-256 local do zip com o arquivo .sha256 e com o digest exibido na página da Release
(Get-FileHash mediaopti-<version>-win64.zip -Algorithm SHA256).Hash
# Confira que o zip foi gerado pelo workflow de release deste repositório (GitHub CLI)
gh attestation verify mediaopti-<version>-win64.zip --repo Guilherme-Weber/mediaopti
```

</details>

## Requisitos e formatos suportados

| Componente | Requisito | Observações |
| --- | --- | --- |
| Sistema | Windows 10 ou 11 (64 bits) | Aplicativo nativo Win32 + Slint; não exige privilégios de administrador. |
| Codificação de vídeo | GPU NVIDIA com NVENC (RTX 40+ para AV1) | HEVC e H.264 NVENC rodam em GPUs NVIDIA anteriores; `x264` na CPU funciona em qualquer máquina. |
| Ferramentas incluídas | Empacotadas no zip da release | FFmpeg, oxipng, ECT, mozjpeg (`jpegtran`/`cjpeg`/`djpeg`), cjpegli, gifsicle, libjxl (`ssimulacra2`), FLAC, OptiVorbis, qpdf, MuPDF, 7-Zip. |
| Download opcional | `pingo` e `beeim` | Baixados na primeira abertura de `css-ig.net` para `%APPDATA%\mediaopti\tools` (verificados semanalmente; instalados apenas ao clicar). |

| Tipo | Extensões | Método |
| --- | --- | --- |
| Vídeos | `mp4`, `mkv`, `mov`, `avi`, `wmv`, `webm`, `flv`, `m4v`, `mts`, `m2ts`, `ts`, `3gp`, `mpg`, `mpeg`, `ogv`, `asf`, `bik`, `xmv`, `pss`; `gif` e `webp` animados | NVENC AV1, HEVC ou H.264, ou `x264` |
| Imagens | `png`, `jpg` (`jpeg`, `jpe`, `jfif`), `gif`, `bmp`, `tga` | oxipng, ECT, pingo, beeim, jpegtran, jpegli, gifsicle |
| Áudio | `flac`, `mp3`, `ogg`, `oga`, `opus`, `wav`, `m4a` (ALAC), `aif`, `aiff`, `aifc`, `ape`, `wv`, `tta` | FLAC, OptiVorbis; capas passam pelo pipeline de imagens |
| Documentos | `pdf`, `docx`, `xlsx`, `pptx`, `docm`, `xlsm`, `pptm`, `odt`, `ods`, `odp`, `odg`, `epub`, `cbz`, `cbr`, `zip`, `rar` (opcional) | qpdf, MuPDF, 7-Zip, ECT; imagens embutidas passam pelo pipeline de imagens |

Conversões sem perdas opcionais (ligadas por padrão em **Configurações**): WAV, AIFF, ALAC, APE, WavPack e TTA para FLAC; BMP e TGA para PNG; CBR para CBZ. RAR para 7z é opcional. Veja [docs/formats.md](docs/formats.md) para detalhes por formato e exclusões.

## Uso rápido e CLI

1. Na página **Fila**, escolha pastas ou arraste arquivos e pastas para a janela.
2. Clique em **Iniciar**. Os estágios rodam na ordem do gargalo: vídeos na GPU, depois áudio e documentos, depois imagens em todos os núcleos livres da CPU.
3. **Pause** encerra codificadores de forma limpa (pedindo ao NVENC para sair com `q`, nunca matando o processo) e retoma vídeos da última etapa concluída; **Stop** deixa intactos os originais não finalizados.

```powershell
mediaopti.exe [--start] [--page=settings|about|advanced] [pasta]
```

`--start` inicia imediatamente com as configurações salvas, ideal para o Agendador de Tarefas (nunca na raiz de um disco, onde a pasta apenas carrega sem iniciar). Para bibliotecas com centenas de milhares de arquivos, troque **Originais substituídos** em **Configurações** para **Mover para uma pasta de backup** em vez da Lixeira.

## Documentação

O [guia de uso](docs/pt-BR/user-guide.md) está em português. A documentação técnica detalhada está
em inglês em `docs/`:

| Documento | Conteúdo |
| --- | --- |
| [docs/benchmarks.md](docs/benchmarks.md) | Resultados no corpus, comparativo com pingo e FileOptimizer, pontuação de qualidade e reprodução |
| [docs/how-it-works.md](docs/how-it-works.md) | Pipeline em estágios, admissão `ResourceBudget`, regras de verificação, recuperação de queda e histórico |
| [docs/formats.md](docs/formats.md) | Métodos, checagens, conversões e formatos deixados intactos |
| [docs/pt-BR/user-guide.md](docs/pt-BR/user-guide.md) | Guia de uso em português: controles da fila, CLI, cada configuração, opções avançadas e arquivos em `%APPDATA%\mediaopti` |
| [docs/adr/](docs/adr/) | Nove registros de decisão arquitetural (ADRs) com medições e ideias descartadas |
| [docs/known-failures.md](docs/known-failures.md) | Causas de falhas reais, linhas de log e correções |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Compilação, suítes de teste, invariantes de segurança e processo de release |
| [GLOSSARY.md](GLOSSARY.md) | Termos do domínio usados no código e na documentação, com os identificadores em Rust |
| [SECURITY.md](SECURITY.md) | Versões suportadas, fronteiras de confiança, verificação de atualizações e reporte de vulnerabilidades |
| [CHANGELOG.pt-BR.md](CHANGELOG.pt-BR.md) | Histórico de versões (desde a 3.6.0; as anteriores no [CHANGELOG.md](CHANGELOG.md)) |

## Dados e rede

Configurações, histórico, journal e logs ficam em `%APPDATA%\mediaopti`. O programa acessa apenas dois domínios: GitHub (checagem de releases e atualizações verificadas por SHA-256) e `css-ig.net` (download de `pingo` e `beeim` e checagem semanal de atualizações). Nenhuma telemetria é enviada. Veja [SECURITY.md](SECURITY.md) para detalhes.

## Compilação a partir do código-fonte

Exige Windows 10/11 x64, Rust (MSVC; o `rust-toolchain.toml` fixa a versão), ferramentas de build C++ do Visual Studio e Scoop. As instruções completas estão em [CONTRIBUTING.md](CONTRIBUTING.md).

```powershell
powershell -ExecutionPolicy Bypass -File scripts/fetch-ffmpeg.ps1
powershell -ExecutionPolicy Bypass -File scripts/fetch-tools.ps1
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

## Créditos e licença

O `mediaopti` evoluiu a partir do [batchviproc](https://github.com/kachurovskiy/batchviproc) de Maxim Kachurovskiy e é distribuído sob a [Licença MIT](LICENSE). O FFmpeg e as ferramentas empacotadas mantêm suas próprias licenças, listadas em `THIRD-PARTY.txt` dentro do zip da release.

Ícone do aplicativo: [Media icons created by Flat Icons - Flaticon](https://www.flaticon.com/free-icons/media), usado sob a licença do Flaticon.

Desenvolvido com ajuda do [Claude Code](https://www.anthropic.com/claude-code).
