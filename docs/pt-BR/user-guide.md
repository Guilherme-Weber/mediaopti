# Guia de uso

Como usar o mediaopti e o que cada configuração faz. Para o que acontece com cada tipo de
arquivo, veja [Formats](../formats.md) (em inglês). Este guia é a versão em português de
[docs/user-guide.md](../user-guide.md); em caso de diferença, vale a versão em inglês.

## Rodando um lote

1. Na página **Fila**, solte arquivos ou pastas na janela, ou clique na área de soltar para
   escolher pastas. As pastas são examinadas com as subpastas. Arquivos soltos durante uma
   execução entram na fila em andamento. Depois de listar os arquivos, o exame confere quais
   GIFs e WebPs são animados e lê os arquivos com o mesmo tamanho de outros já processados, para
   reconhecer os que só foram movidos, renomeados ou copiados. Num HD com uma biblioteca grande
   isso leva minutos; a janela mostra cada etapa e a contagem.
2. Clique em **Iniciar**. A fila roda em etapas, cada uma dimensionada pelo seu gargalo: vídeos
   na GPU, depois áudios e documentos (até metade dos processos da CPU cada), depois imagens em
   todos os processos livres. Quando a pasta carregada é a raiz de uma unidade (`C:\`, `D:\`),
   o Iniciar pergunta antes: uma unidade inteira guarda arquivos de programas e jogos que param
   de funcionar quando um `.bik` ou `.webm` vira `.mp4`.
3. **Pausar** encerra os processos em andamento e devolve os arquivos deles para o início da
   fila. Um vídeo continua da última etapa concluída, com resultado idêntico; os outros arquivos
   recomeçam, o que leva segundos. **Parar** encerra a execução; os originais dos arquivos não
   concluídos ficam intactos.

O log de **Atividade** mostra uma linha por arquivo. As falhas aparecem em vermelho, com a
causa; **Abrir pasta de logs** mostra os logs completos.

### Linha de comando

```
mediaopti.exe [--start] [--page=settings|about|advanced] [pasta]
```

Abre a pasta na fila. Com `--start`, a execução começa na hora com as configurações salvas, o
que serve para o Agendador de Tarefas; ela nunca começa sozinha na raiz de uma unidade: nesse
caso a pasta é carregada e o log diz por que a execução não começou. `--page` abre a janela em
outra página.

## Configurações

As configurações são salvas assim que mudam. **Restaurar padrões** volta aos valores iniciais.

### Idioma

A janela fica em inglês ou em português do Brasil. Na primeira abertura ela segue o idioma do
Windows; **Idioma**, no alto de Configurações, troca na hora, também durante uma execução, e
**Restaurar padrões** mantém a escolha. O log de atividade na janela também segue o idioma, mas
os arquivos de log no disco ficam em inglês, para que `scripts/log-summary.ps1` e
[Known failures](../known-failures.md) continuem funcionando com eles. Uma mensagem sem tradução
aparece em inglês.

### Vídeos

| Configuração | Opções (a primeira é o padrão) |
|---|---|
| Codificador | AV1 NVENC (10 bits), HEVC NVENC (10 bits), H.264 NVENC, x264 (CPU) |
| Tarefas em paralelo | 4, 3, 2 ou 1. Duas codificações já saturam o NVENC em 1440p e 4K; mais tarefas ajudam com vídeos curtos ou pequenos. |
| Qualidade | Equilibrada, Alta qualidade, Compacta |
| Velocidade de codificação | Lento (NVENC p7, melhor), Médio, Muito rápido |
| Se não ficar menor | VMAF 93, VMAF 95, Desligado (só o preset): o piso de qualidade das novas tentativas mais fortes |
| GIFs animados | Acima de 1 MB viram vídeo, Acima de 5 MB viram vídeo, Todos os GIFs animados viram vídeo, Manter todos os GIFs como GIF |

O AV1 NVENC exige uma GPU RTX série 40 ou mais nova.

### Imagens

| Configuração | Opções (a primeira é o padrão) |
|---|---|
| Qualidade | Visualmente sem perdas (SSIMULACRA2 93 ou mais), Alta qualidade (85), Menor (80, leve banding de perto), Só sem perdas |
| Extensões erradas | Manter os nomes, Renomear para o formato real (um JPEG chamado `.png` vira `.jpg`) |
| Imagens ao mesmo tempo | Automático (núcleos menos um), ou de 1 a 200. É um limite máximo: além do número automático, uma imagem só começa quando a memória livre cobre ela e todas as que já estão rodando. Com imagens grandes, a memória raramente permite mais que o número automático. Um número maior não foi mais rápido no nosso teste (400 imagens), porque o processador já fica ocupado. Um número menor também limita áudios e documentos; um maior não os aumenta. |

### Áudios e documentos

| Configuração | Opções (a primeira é o padrão) |
|---|---|
| Capas | Com perdas no nível de qualidade de Imagens, Só sem perdas |
| PDF | Imagens visualmente sem perdas (cada página renderizada e conferida), Só sem perdas |

Cada tipo (vídeos, imagens, áudios, documentos) tem a própria chave liga/desliga.

### Arquivos

- **Conversões**, todas ligadas por padrão: WAV, AIFF, ALAC, APE, WavPack e TTA para FLAC
  (quando fica menor); BMP e TGA para PNG; CBR para CBZ. Todas são sem perdas e verificadas; a
  extensão do arquivo muda. **RAR → 7z** (quando fica menor) vem desligada: um 7z não tem
  registro de recuperação, e RARs com um, com comentário, links, fluxos NTFS ou vários volumes
  ficam como estão.
- **Originais substituídos**: Mover para a Lixeira (padrão), Mover para uma pasta de backup ou
  Excluir permanentemente. A pasta de backup espelha a estrutura da pasta examinada; por padrão
  ela fica ao lado da pasta examinada, como `<pasta> (originals)`. Para centenas de milhares de
  arquivos, use a pasta de backup: a Lixeira fica lenta nessa escala e descarta os itens mais
  antigos quando está cheia. Com a Lixeira escolhida, **Iniciar** compara a Lixeira de cada
  unidade (o tamanho máximo, definido nas propriedades da Lixeira, menos o que ela já guarda)
  com o tamanho dos arquivos da fila naquela unidade, e o registro de atividades avisa quando a
  execução pode não caber ("Lixeira: F:\ tem espaço para mais ...") ou quando a Lixeira da
  unidade está desativada.
- **Arquivos temporários**: a pasta temporária do sistema por padrão. Cada tarefa reserva lá
  cerca de quatro vezes o tamanho do seu arquivo; quando falta espaço na unidade, a tarefa
  trabalha em `<unidade>\.mediaopti-temp`, na própria unidade do arquivo.

## Página Sobre

- **Atualizações**: a versão mais nova no GitHub. **Atualizar e reiniciar** baixa a versão,
  confere o SHA-256, substitui os arquivos do programa e reinicia; configurações e histórico são
  mantidos. Só fica disponível enquanto nenhum lote está na fila ou rodando.
- **Atalho**: **Adicionar ao menu Iniciar** cria um atalho no menu Iniciar do seu usuário do
  Windows. Se a pasta do app mudou de lugar, ou se o atalho abre outra cópia, o cartão avisa e
  **Apontar para esta cópia** corrige. Para remover, clique com o botão direito no atalho no menu
  Iniciar e apague o arquivo do local dele.
- **Ferramentas**: cada ferramenta externa com a versão e a origem. O pingo e o beeim são
  verificados uma vez por semana e só são instalados quando você clica em **Instalar**.
- **Dados**: a pasta de dados e os logs, e **Esquecer o histórico de processados**, que torna
  todos os arquivos elegíveis de novo.

### Opções avançadas

Servem para testes e diagnóstico. Todo resultado continua sendo verificado antes de um arquivo
ser substituído.

| Opção | Padrão | Efeito |
|---|---|---|
| Decodificação na GPU | Ligada | Decodifica H.264, HEVC, AV1 e VP9 na GPU quando o resultado é idêntico bit a bit ao da CPU. |
| Remover faixas de dados | Desligada | Descarta faixas de dados que nenhum contêiner consegue manter (telemetria da GoPro, metadados do iPhone). Desligada, esses vídeos ficam como estão. |
| Remover metadados | Desligada | Remove EXIF, comentários e textos das imagens e o preenchimento das tags de FLAC e MP3. Perfis de cor, rotação e tags de áudio ficam. Uma subopção refaz arquivos processados sem ela. |
| Partes do esforço máximo | Padrão medido | Cada etapa extra de otimização do esforço máximo. Só o ECT em PNG vem ligado; as outras ganharam muito pouco nos benchmarks. |

## Pasta de dados

`%APPDATA%\mediaopti` guarda:

- `ui-settings.json`: as configurações.
- `processedFiles.txt`: arquivos processados por caminho (um SHA-256 do caminho).
- `processed-content.tsv`: arquivos processados por conteúdo (BLAKE2b-128), para que um arquivo
  movido ou copiado seja reconhecido.
- `content-hashes.tsv`: hashes dos arquivos que um exame comparou pelo conteúdo, para que o próximo
  não os leia de novo enquanto o tamanho e a data forem os mesmos. Pode ser apagado.
- `pending-replacements.txt`: diário de recuperação após falha em uso (vazio quando ocioso).
- `backup-folders.txt`: pastas de backup já usadas, excluídas dos próximos exames.
- `tools\`: binários do pingo e do beeim, baixados na primeira abertura.
- `logs\`: `mediaopti.log` (o anterior fica como `mediaopti.1.log`) e `failures.log`, que guarda
  toda linha de falha de todas as execuções.

Na primeira abertura, os históricos dos antecessores do mediaopti, batchviproc e imageopti, são
importados.
