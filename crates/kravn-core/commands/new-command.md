---
description: Crea un comando / del proyecto que puede usar cualquier modelo
argument-hint: "<qué tiene que hacer>"
---
Creá un comando en `.kravn/commands/<nombre>.md`, en la raíz del proyecto. El nombre va en inglés, en minúsculas y con guiones.

```markdown
---
description: <qué hace, en una frase>
argument-hint: "<qué se escribe después del comando>"
---
<instrucciones para el modelo>
```

Escribí el texto como un pedido completo, en segunda persona. Donde vaya lo que el usuario escribe después del comando, poné el signo `$` seguido de `ARGUMENTS`, sin espacio.

Al terminar, avisá que se usa con `/<nombre>` en las ventanas nuevas de Kravn.

Pedido: $ARGUMENTS
