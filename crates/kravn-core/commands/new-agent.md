---
description: Crea un agente del proyecto, con el modelo que elijas de cualquier proveedor
argument-hint: "<qué tiene que hacer y con qué modelo>"
---
Creá un agente en `.kravn/agents/<nombre>.md`, en la raíz del proyecto. El nombre va en inglés, en minúsculas y con guiones.

```markdown
---
name: <nombre>
description: <qué hace y cuándo usarlo, en una o dos frases>
model: <proveedor>/<modelo>
tools: Read, Write, Edit, Bash, Grep, Glob
---
<instrucciones del agente>
```

- `model`: `claude/sonnet`, `claude/opus`, `claude/haiku`, `openai/terra` (el más nuevo de esa familia), `openai/<nombre completo>`, `gemini/helium` (el primero de Antigravity que se llame así) u `ollama/<nombre completo>`, por ejemplo `ollama/huihui_ai/qwen3.5-abliterated:9b`. Si un modelo de Ollama no está, Kravn lo descarga la primera vez. Con `inherit` usa el de la conversación.
- `tools`: opcional. Sin `Write`, `Edit` ni `Bash`, el agente no puede cambiar nada.
- `effort`: opcional, `low`, `medium` o `high`.

Un modelo local chico sirve para tareas acotadas. Si el usuario no eligió modelo, proponé uno y explicá por qué en una línea.

El agente no ve la conversación y devuelve un solo mensaje: las instrucciones tienen que decir qué entregar.

Al terminar, avisá que funciona en las conversaciones nuevas.

Pedido: $ARGUMENTS
