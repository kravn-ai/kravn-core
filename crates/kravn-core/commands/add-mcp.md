---
description: Agrega un servidor MCP para todos los modelos
argument-hint: "<nombre, comando o dirección del servidor>"
---
Agregá un servidor MCP a la configuración de Kravn Code, que vale para todos los modelos.

- Para este proyecto: `.kravn/mcp.json` en la raíz del proyecto. Se comparte con el repositorio. Es la opción por defecto.
- Para todos los proyectos del usuario: `~/.kravn/mcp.json`. Usala solo si lo pide.

Formato, el mismo que usa `.mcp.json`:

```json
{
  "mcpServers": {
    "ejemplo-local": { "command": "npx", "args": ["-y", "paquete"], "env": { "API_KEY": "${API_KEY}" } },
    "ejemplo-remoto": { "type": "http", "url": "https://…/mcp", "headers": { "Authorization": "Bearer ${TOKEN}" } }
  }
}
```

1. Si el archivo existe, agregá el servidor sin tocar los demás.
2. Nunca escribas una clave en el archivo del proyecto: poné `${NOMBRE}` y decile al usuario qué variable de entorno tiene que definir.
3. Si no sabés el comando o la dirección exactos, buscalos en la documentación del servidor o preguntá. No los inventes.
4. Comprobá que el archivo quedó como JSON válido.

Al terminar, avisá que el servidor aparece en las conversaciones nuevas.

Servidor pedido: $ARGUMENTS
