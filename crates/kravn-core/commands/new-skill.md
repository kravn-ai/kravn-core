---
description: Crea una skill del proyecto que puede usar cualquier modelo
argument-hint: "<qué tiene que hacer>"
---
Creá una skill en `.kravn/skills/<nombre>/SKILL.md`, en la raíz del proyecto. El nombre va en inglés, en minúsculas y con guiones.

```markdown
---
name: <nombre>
description: <qué hace y cuándo usarla, en una o dos frases>
---
<instrucciones>
```

1. La descripción decide cuándo la usa un modelo: nombrá las situaciones concretas.
2. Escribí pasos que se puedan seguir y comprobar, sin depender de una herramienta de un programa en particular.
3. Si necesita guiones o plantillas, ponelos en la misma carpeta y nombralos con ruta relativa.
4. Si falta información para que sea útil, preguntá antes de crearla.

Al terminar, avisá que se usa con `/<nombre>` o que el modelo la elige solo, en las conversaciones nuevas.

Pedido: $ARGUMENTS
