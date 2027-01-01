# rustyRemote

[English](README.md) | Português

Gerenciador de conexões remotas para Windows, no estilo do mRemoteNG, feito em Rust + egui. A interface é em português ou inglês: segue o Windows e pode ser trocada em **⋮ → Sobre o rustyRemote**.

- **RDP embutido em abas** (controle ActiveX do Windows), reconecta no tamanho da janela ao maximizar.
- **SSH** em terminal na aba, com senha salva, e janela de arquivos **SFTP** (enviar, baixar, permissões, editor com Ctrl+F).
- **VNC** em aba (Ctrl+Alt+Del, área de transferência) e **páginas web** (HTTP/HTTPS) em aba.
- Busca **Ctrl+K** para achar e abrir qualquer conexão; Conexão rápida para RDP, SSH, VNC e HTTP.
- Credenciais da pasta que as conexões podem herdar, e **Excluídos recentemente** (restaura em até 30 dias).
- Recursos RDP por conexão: área de transferência, unidades de disco, impressoras, combinações de teclas, sessão de console, som.
- Pastas, favoritos, recentes, busca, conexão rápida, status online de cada host.
- Senhas no **Gerenciador de Credenciais do Windows**, nunca em arquivo.
- Exportar/importar conexões em arquivo `.rrmg` criptografado (Argon2id + AES-256-GCM).
- Tema Dracula e tema claro.
- Atualização automática pelas Releases deste repositório.

## Instalar

Baixe o `rustyRemote-win-Setup.exe` da [última release](../../releases/latest) e execute. O app instala em `%LocalAppData%\rustyRemote`, cria atalho e se atualiza sozinho.

As conexões ficam em `%APPDATA%\rustyRemote\connections.json`.

## Compilar

```
cargo build --release
```

O executável sai em `target\release\rustyRemote.exe`.

## Publicar uma versão

Requer o [vpk](https://docs.velopack.io) (`dotnet tool install -g vpk`).

1. Suba `version` no `Cargo.toml`.
2. `cargo build --release`
3. Copie `target\release\rustyRemote.exe` para uma pasta vazia, por exemplo `pub`.
4. `vpk pack -u rustyRemote -v X.Y.Z -p pub -e rustyRemote.exe --packTitle rustyRemote`
5. `vpk upload github --repoUrl https://github.com/norbertojr/rustyRemote --token <token> --publish --releaseName vX.Y.Z --tag vX.Y.Z`

Os apps instalados baixam a versão nova ao abrir ou na verificação de hora em hora, e mostram um aviso para reiniciar.

## Licença

[MIT](LICENSE)
