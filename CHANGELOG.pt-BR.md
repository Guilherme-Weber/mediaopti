# Histórico de mudanças

Mudanças relevantes do mediaopti, das mais novas para as mais antigas. O formato segue o
[Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/) e as versões seguem o
[Versionamento Semântico](https://semver.org/lang/pt-BR/): uma versão de correção corrige erros
ou atualiza ferramentas e dependências, uma versão menor traz recursos novos e uma versão maior
muda configurações ou o modo de uso. Este arquivo começa na 3.6.0, a primeira com a interface
em português; as versões anteriores estão no [CHANGELOG.md](CHANGELOG.md) (em inglês) e nas
[releases do GitHub](https://github.com/Guilherme-Weber/mediaopti/releases).

## [Não lançado]

## [3.9.0] - 2026-12-27

### Adicionado

- **Atalho no menu Iniciar:** Sobre > Atalho pode adicionar o mediaopti ao menu Iniciar e
  avisa quando o atalho de lá abre outra cópia.

### Alterado

- **Dependências:** `zip` 9.10, `tokio` 1.54.2, `walkdir` 3.1.1 e as indiretas nas versões
  compatíveis mais recentes com pelo menos 7 dias. A `field-offset` 0.3.8 (usada pelo Slint)
  entrou no dia em que saiu, porque o autor retirou as versões anteriores por uma falha de
  segurança de memória. Nenhuma mudança no que é gravado.

### Corrigido

- **Versões das ferramentas na janela estreita:** a lista em Sobre > Ferramentas cortava algumas
  ("4..." em vez de 4.1.5). Agora ela usa uma coluna quando duas não cabem.
- **Limite do GitHub ao procurar atualizações:** sem login, o GitHub responde 60 consultas por
  hora por rede. A página Sobre mostrava "curl: (22) ... error: 403"; agora ela explica o limite
  e diz a partir de que horas tentar de novo.

## [3.8.0] - 2026-12-22

### Adicionado

- **Imagens ao mesmo tempo:** Configurações > Imagens define quantas imagens rodam juntas, até
  200 (por padrão é automático: todos os núcleos menos um). É um limite máximo: além do número
  automático, uma imagem só começa quando a memória livre cobre ela e todas as que já estão
  rodando.
- **Etapas do exame:** depois de listar as pastas, o exame agora diz o que ainda está fazendo
  (conferindo quais GIFs e WebPs são animados, comparando com o histórico, comparando arquivos
  pelo conteúdo), com contagem e barra de progresso. Antes ele ficava parado no total de arquivos.

### Alterado

- **Exame mais rápido de bibliotecas grandes:** o exame só abre um GIF ou WebP quando ser animado
  decide o que acontece com ele. Em uma biblioteca com 67.700 deles, só 3.200 ainda são abertos
  (em um disco rígido, cada um é um movimento da cabeça de leitura).
- **Arquivos comparados pelo conteúdo são lidos uma vez só:** todo exame lia inteiros os arquivos
  com o mesmo tamanho de um já processado (cerca de 4.400 em uma biblioteca grande, 60 a 100
  segundos em um disco rígido). Os hashes deles agora ficam em `content-hashes.tsv`, na pasta de
  dados, e valem enquanto o tamanho e a data do arquivo forem os mesmos.
- **PNGs com perda mais rápidos nos níveis de qualidade 85 e 80:** a busca não tenta mais as
  qualidades baixas em que o beeim gera sempre o mesmo arquivo, e começa pela menor que muda o
  resultado, que muitas vezes já resolve. Em 389 imagens, 885 s viraram 524 s no nível 80 e 838 s
  viraram 516 s no 85, com os mesmos arquivos no fim.
- **Ferramentas:** qpdf 12.4.4, que corrige falhas de segurança.

### Corrigido

- **Cancelar durante o exame:** era ignorado enquanto os arquivos eram comparados pelo conteúdo.
- **Conteúdo igual é decidido pelo conteúdo:** dois arquivos dos quais nada pôde ser
  decodificado (imagem, página de PDF ou faixa de áudio danificada) contavam como iguais, e um CBR
  era comparado com um CBZ já existente só pela soma de verificação, sem os arquivos de uma pasta
  que não pôde ser listada. Agora só contam como iguais quando o conteúdo foi lido e confere.
- **Erros que não apareciam:** um histórico, configurações, diário de recuperação ou lista de
  pastas de backup que não pode ser lido ou salvo agora aparece no registro de atividade, em vez
  de ser tratado como vazio ou como salvo. Uma ferramenta cuja saída foi cortada por um erro de
  leitura conta como falha da ferramenta.
- **Textos sem tradução:** o aviso sobre processar uma unidade inteira e dois textos de andamento
  apareciam em inglês na interface em português.

## [3.7.1] - 2026-12-13

### Corrigido

- **Rótulos longos de caixas de seleção:** um rótulo mais largo que a coluna (a conversão de WAV
  para FLAC em Configurações > Arquivos) invadia a coluna ao lado; agora quebra para uma segunda
  linha.

## [3.7.0] - 2026-12-13

### Adicionado

- **Conferência da Lixeira:** com os originais indo para a Lixeira, Iniciar compara a Lixeira
  de cada unidade (o tamanho máximo menos o que ela já guarda) com os arquivos da fila naquela
  unidade, e o registro de atividades avisa quando a execução pode passar do limite (o Windows
  então apaga de vez os itens mais antigos, sem avisar) ou quando a Lixeira da unidade está
  desativada.
- **RAR para 7z (opcional):** Configurações > Conversões > RAR → 7z recompacta um RAR como 7z
  (LZMA2, esforço máximo) quando fica menor, depois de conferir o tamanho e o CRC de cada
  arquivo. RARs com registro de recuperação, comentário, links, fluxos NTFS ou vários volumes, e
  os criptografados, ficam como estão.

### Alterado

- **Releases gerados pelo GitHub Actions:** o zip de cada versão agora é gerado a partir do
  commit da tag por um workflow público, com o mesmo ffmpeg e as mesmas ferramentas com que os
  testes rodaram (conferidos por SHA-256), e vem com um arquivo `.sha256` e um atestado de
  procedência: `gh attestation verify mediaopti-<versão>-win64.zip --repo
  Guilherme-Weber/mediaopti`.

### Corrigido

- **Tamanhos no limite da unidade:** um tamanho logo abaixo de 1 MB aparecia como "1023 KB"
  e um logo abaixo de 1 GB como "1024,0 MB" (na lista de arquivos, no espaço economizado e
  nas linhas "Economizados" do registro de atividades). Agora a unidade segue o valor
  arredondado: os dois aparecem como "1,0 MB" e "1,0 GB".
- **Conferência do tempo dos vídeos:** o número de uma faixa lido da listagem de pacotes do
  ffmpeg dimensionava uma tabela, então um número absurdo nessa listagem podia fazer o
  programa pedir terabytes de memória e fechar. Agora as faixas são procuradas pelo número. O
  próprio ffmpeg nunca escreveu um número assim.

## [3.6.3] - 2026-12-10

### Corrigido

- **VMAF de vídeos AVI, Ogg e MPEG-2:** a medição da nova tentativa com mais qualidade
  pareava os quadros pelo horário, o que deixava esses vídeos um ou mais quadros fora de
  sincronia e dava notas de até 27 a codificações boas, que então eram recusadas. Agora cada
  janela medida pareia os quadros do jeito em que as imagens mais combinam (pelo horário ou
  pela posição, escolhido pelo PSNR numa cópia pequena). Vídeos MP4 e MKV são medidos como
  antes.

### Alterado

- **Benchmarks:** o `docs/benchmarks.md` agora usa um conjunto público de 324 arquivos de
  nove fontes (fotos de câmera, Wikimedia Commons, vídeos da NASA e do Internet Archive, filmes
  do Blender, GIFs, FLAC/WAV, arXiv e PDFs digitalizados), listados com endereço e SHA-256 em
  `docs/benchmark-corpus.tsv`.
- **Regras do código conferidas na compilação:** o `clippy.toml` recusa iniciar processos
  diretamente, encerrar um processo à força, apagar, renomear e copiar arquivos diretamente e
  caixas de mensagem do sistema fora dos lugares autorizados, e cada um deles diz por quê
  (`src/architecture.rs`).

## [3.6.2] - 2026-12-10

### Segurança

- **`serde_json` 1.0.157:** corrige RUSTSEC-2026-0649, RUSTSEC-2026-0650 (estouro de pilha
  com entrada não confiável, como a informação de versão que o atualizador lê) e
  RUSTSEC-2026-0659. `serde` 1.0.229 e `pin-project-lite` 0.2.17, ambos retirados pelos
  autores, foram substituídos.

### Alterado

- **Dependências:** Slint 1.19.1, `zip` 9.9, `windows`/`windows-sys` 0.101, `sha2` e
  `blake2` 0.11, `walkdir` 3 e as atualizações compatíveis de todas as outras. As chaves do
  histórico não mudaram (valores de SHA-256 e BLAKE2b-128 fixados nos testes).
- **Ferramentas:** qpdf 12.4.3. Compilado e testado com Rust 1.100.1.
- **Nenhuma mudança nos resultados:** a v3.6.1 e a 3.6.2 rodadas nos mesmos 95 arquivos
  (imagens, fotos de celular, GIFs, FLAC, MP3, PDFs, vídeos) geraram saídas idênticas byte a
  byte; os PDFs diferem só na segunda metade do `/ID`, que o qpdf renova a cada gravação.

## [3.6.1] - 2026-12-04

### Alterado

- **Tempo restante e decimais no idioma da interface:** as estimativas de tempo restante
  ("cerca de um minuto", "cerca de {} min", "cerca de {} h {} min", "cerca de {} dias {} h") e
  os números exibidos (velocidade `x`, `GB VRAM`, velocidade por tarefa, `arquivos/min`) agora
  seguem o idioma ativo (vírgula decimal e textos em português no `pt-BR`), por funções
  centralizadas em `src/i18n.rs`.
- **Módulos mais separados e mais fáceis de testar:**
  - Separados a execução de ferramentas externas (`src/tools.rs`), a lógica pura de faixas,
    planos e argumentos do FFmpeg para vídeo (`src/video_spec.rs`), o `VideoEncoder` tipado
    (`src/args.rs`) e uma camada de apresentação da interface sem Slint
    (`src/app/presenter.rs`, `SettingsStore` + `AdvancedPrefs` em `src/app/prefs.rs` e os
    fluxos da página Sobre por uma fila de mensagens em `src/app/controller.rs`).
  - A reserva de memória de VRAM e da nova tentativa com VMAF foi para o `ResourceBudget`, o
    estado do diário de substituições ficou no `CommitJournal`, os ganchos globais de teste e
    de cancelamento (`JOB_TOKEN`, `PROBE_FAILS_ON`, `PANIC_ON`, `LOSSLESS_ONLY_ON`) deram lugar
    a tokens de cancelamento explícitos e às interfaces substituíveis `VideoRunner` e
    `CpuRunner`, e os imports com curinga saíram de `src/engine/`.
  - Novos testes unitários rápidos, no próprio processo, para o planejamento e o fluxo de
    vídeo, a orquestração dos trabalhos de CPU, os casos de borda do diário e das
    substituições, a gravação das configurações, a formatação no idioma e o estado da
    interface (205 testes).

## [3.6.0] - 2026-12-02

### Adicionado

- **Interface em português do Brasil:** **Configurações > Idioma** troca a janela entre
  inglês e português na hora. A primeira abertura segue o idioma em que o Windows aparece. O
  registro de atividade da janela também é traduzido; os arquivos de log no disco continuam
  em inglês. Os números seguem o idioma (12.343 e 45,2 MB em português).
- **Documentação:** READMEs em inglês e em português do Brasil (`README.md`,
  `README.pt-BR.md`), guia de contribuição, política de segurança, guia de uso, referência de
  formatos, visão geral da arquitetura, benchmarks contra o pingo e o FileOptimizer num
  conjunto público e oito registros de decisão.

### Alterado

- **Fotos Samsung com um trailer de metadados são otimizadas:** um trailer Samsung "SEF"
  depois da imagem que guarda só metadados (98 bytes com o horário da foto em fotos de
  celular Samsung) não faz mais a foto ser pulada. A imagem é otimizada e o trailer é recolocado
  byte a byte. Fotos com movimento (um vídeo no trailer), mapas de ganho e segundas imagens
  continuam deixando o arquivo como está. Em 8 fotos reais de celular Samsung: 7,2% menores, com
  pixels, EXIF e trailer idênticos.
- **Novo ícone** (janela, barra de tarefas, Explorador de Arquivos e página Sobre).
- **Um disco inteiro nunca é processado sem pedir:** o `--start` não inicia mais uma execução
  quando a pasta é a raiz de um disco (a pasta é carregada e o log diz por quê), e
  **Iniciar** pede confirmação nesse caso.

[Não lançado]: https://github.com/Guilherme-Weber/mediaopti/compare/v3.9.0...HEAD
[3.9.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.9.0
[3.8.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.8.0
[3.7.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.7.1
[3.7.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.7.0
[3.6.3]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.3
[3.6.2]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.2
[3.6.1]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.1
[3.6.0]: https://github.com/Guilherme-Weber/mediaopti/releases/tag/v3.6.0
