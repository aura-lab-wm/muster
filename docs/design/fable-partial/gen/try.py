import sys
sys.path.insert(0, 'gen')
import mock, screens
name = sys.argv[1]; pol = sys.argv[2] if len(sys.argv) > 2 else 'dark'
fn = getattr(screens, name)
args = sys.argv[3:]
s = fn('color', *args)
th = mock.theme(pol)
open(f'out/{name}-{pol}.html', 'w').write(mock.page(s, th, f'muster · {name} · {pol}'))
print('wrote', f'out/{name}-{pol}.html')
