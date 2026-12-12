import time
import pyatspi

for attempt in range(30):
    desktop = pyatspi.Registry.getDesktop(0)
    matches = []
    for app in desktop:
        if app and 'pibble' in app.name.lower():
            matches.append(app)
    if matches:
        break
    time.sleep(0.2)
else:
    raise SystemExit('Pibble application not exposed on AT-SPI')

def walk(node, depth=0):
    print('  ' * depth, node.getRoleName(), repr(node.name))
    try:
        text = node.queryText()
        print('TEXT', repr(text.getText(0, -1)), 'caret', text.caretOffset, 'selections', text.getNSelections())
    except NotImplementedError:
        pass
    for child in node:
        if child:
            walk(child, depth + 1)

for app in matches:
    walk(app)
time.sleep(3)
for app in matches:
    walk(app)
