# rustyRemote

Gerenciador de conexões remotas para Windows, no estilo do mRemoteNG, feito em Rust + egui.

- **RDP embutido em abas** (controle ActiveX do Windows), reconecta no tamanho da janela ao maximizar.
- **SSH** em terminal na aba, com senha salva.
- Recursos RDP por conexão: área de transferência, unidades de disco, impressoras, combinações de teclas, sessão de console, som.
- Pastas, favoritos, recentes, busca, conexão rápida, status online de cada host.
- Senhas no **Gerenciador de Credenciais do Windows**, nunca em arquivo.
- Exportar/importar conexões em arquivo `.rrmg` criptografado (Argon2id + AES-256-GCM).
- Tema Dracula e tema claro.
- Atualização automática pelas Releases deste repositório.

## Instalar

Baixe o `rustyRemote.exe` da [última release](../../releases/latest) e execute. Não precisa instalar.

As conexões ficam em `%APPDATA%\rustyRemote\connections.json`.

## Compilar

```
cargo build --release
```

O executável sai em `target\release\rustyRemote.exe`.

## Publicar uma versão

1. Suba `version` no `Cargo.toml`.
2. `cargo build --release`
3. `gh release create vX.Y.Z target/release/rustyRemote.exe --title vX.Y.Z`

Os apps instalados baixam a versão nova ao abrir e passam a usá-la na próxima abertura.
