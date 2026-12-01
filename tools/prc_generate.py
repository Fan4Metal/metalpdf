"""Writes src/prc/generated.rs, the readers of PRC entities, from src/prc/schema/prc.json (every
structure of the format and its fields in file order, by prc-rs, MIT) and src/prc/schema/prc-display.json
(which structures are read, what is kept of them, and the Rust for the few things prc.json says in its own
terms). A port of Caly.Rendering.Scene3D's PrcReaderGenerator (MIT), which follows prc-rs's
src/generate_rust; see THIRD_PARTY_LICENSES.md.

A PRC section is a stream of bits without lengths: the only way past an entity is to read every field
of it, so every field of every structure on the way to the display data is read, most thrown away. A
structure nothing is kept of becomes a function that returns nothing.

  python tools/prc_generate.py          # writes the file
  python tools/prc_generate.py --check  # fails if the file is not what the inputs give
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = ROOT / 'src' / 'prc' / 'schema'
OUTPUT = ROOT / 'src' / 'prc' / 'generated.rs'


class GeneratorError(Exception):
    pass


# name: (rust type, read, skip or None, minimum bits, default, array reader or None)
BUILTINS = {
    'Boolean': ('bool', 'r.bool()?', None, 1, 'false', None),
    'UnsignedInteger': ('u32', 'r.unsigned()?', None, 1, '0', 'unsigned_integers'),
    'Integer': ('i32', 'r.integer()?', None, 1, '0', 'integers'),
    'Double': ('f64', 'r.double()?', None, 2, '0.0', 'doubles'),
    'String': ('String', 'r.string()?', 'r.skip_string()?', 1, 'String::new()', 'strings'),
    'Character': ('i8', 'r.character()?', None, 8, '0', 'characters'),
    'UnsignedCharacter': ('u8', 'r.unsigned_character()?', None, 8, '0', 'unsigned_characters'),
    'UnsignedShort': ('u16', 'r.unsigned_short()?', None, 16, '0', None),
    'FloatAsBytes': ('f32', 'r.float_as_bytes()?', None, 32, '0.0', 'floats'),
    'NumberOfBitsThenUnsignedInteger': ('u32', 'r.bits_then_unsigned()?', None, 5, '0', 'bit_counted_unsigned_integers'),
    'UserData': ('', '', 'r.skip_user_data()?', 1, '', None),
}
FLOATS = {'f64', 'f32'}
RUST_KEYWORDS = {
    'as', 'break', 'const', 'continue', 'crate', 'else', 'enum', 'extern', 'false', 'fn', 'for', 'if', 'impl', 'in',
    'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub', 'ref', 'return', 'self', 'Self', 'static', 'struct', 'super',
    'trait', 'true', 'type', 'unsafe', 'use', 'where', 'while', 'async', 'await', 'dyn', 'abstract', 'become', 'box',
    'do', 'final', 'macro', 'override', 'priv', 'typeof', 'unsized', 'virtual', 'yield', 'try', 'gen',
}
RESERVED_LOCALS = {'r', 'ctx', 'i', 'n'}
CAST_TYPES = {'u8', 'i8', 'u16', 'i16', 'u32', 'i32', 'u64', 'i64', 'usize', 'isize'}
BINARY = {'&&', '||', '==', '!=', '>=', '<=', '<', '>', '&', '|', '+', '-', '*'}
TOKEN = re.compile(r'\s*(?:(?P<id>[A-Za-z_][A-Za-z_0-9]*(?:::[A-Za-z_][A-Za-z_0-9]*)*)|(?P<num>0x[0-9A-Fa-f]+|[0-9]+)(?P<suffix>[a-z][a-z0-9]*)?|(?P<op>&&|\|\||==|!=|>=|<=|[!&|()<>+\-*.]))')
IDENT = re.compile(r'[A-Za-z_][A-Za-z_0-9]*')


def pascal(name):
    if name.startswith('PRC_TYPE_'):
        name = name[len('PRC_TYPE_'):]
    out = []
    for part in [p for p in name.split('_') if p]:
        shout = len(part) > 1 and part.isupper()
        out.append(part[0].upper() + (part[1:].lower() if shout else part[1:]))
    return ''.join(out)


def snake(name):
    """`AsmFileStructureTree` from `PRC_TYPE_ASM_FileStructureTree`, then snake case for functions."""
    p = pascal(name)
    s = re.sub(r'(?<=[a-z0-9])(?=[A-Z])', '_', p)
    s = re.sub(r'(?<=[A-Z])(?=[A-Z][a-z])', '_', s)
    return s.lower()


def ident(name):
    return 'r#' + name if name in RUST_KEYWORDS else name


def strip_jsonc(text):
    lines = [line for line in text.splitlines() if not line.strip().startswith('//')]
    return re.sub(r',(\s*[}\]])', r'\1', '\n'.join(lines))


class Field:
    def __init__(self, f):
        self.name = f['name']
        self.data_type = f['data_type']
        self.condition = f.get('condition_rust') if isinstance(f.get('condition_rust'), str) else None
        self.size = f.get('size') if isinstance(f.get('size'), str) else None
        self.is_vector = 'is_vec' in f
        m = f.get('multiplicity', 0)
        self.multiplicity = int(m) if m else 0
        self.eligible = [tuple(x) for x in f['eligible_type_ids']] if 'eligible_type_ids' in f else None
        self.expected = f['expected_value'][1] if 'expected_value' in f else None
        self.on_set = [f[k] for k in ('on_set', 'on_set1') if isinstance(f.get(k), str)]
        self.variable_bits = 'vbr' in f or 'tol' in f or 'size1' in f
        self.notes = [f['bug']] if isinstance(f.get('bug'), str) else []


class Structure:
    def __init__(self, name, s, order):
        self.name = name
        self.fields = [Field(f) for f in s['fields']]
        self.on_enter = s.get('on_enter') if isinstance(s.get('on_enter'), str) else None
        self.on_leave = s.get('on_leave') if isinstance(s.get('on_leave'), str) else None
        self.byte_aligned = 'byte_aligned' in s
        self.order = order


def parse_structures(text):
    root = json.loads(text)
    version = root['version']
    result = {}
    order = 0
    # A JSON object with a key twice: Python keeps the later definition in the place of the first, as
    # prc-rs's own generator sees it.
    for name, s in root['structures'][0].items():
        o = result[name].order if name in result else order
        if name not in result:
            order += 1
        result[name] = Structure(name, s, o)
    return result, version


class Generator:
    def __init__(self, structures, overlay, version):
        self.structures = structures
        self.ov = overlay
        self.version = version
        self.out = []
        self.indent = 0
        self.min_bits = {}
        self.report = []

    # ---- what is reached and kept

    def kept_structure(self, name):
        return name in self.ov['keep'] or self.ov['manual'].get(name) == 'kept'

    def kept_field(self, s, f):
        fields = self.ov['keep'].get(s.name)
        return fields is not None and ('*' in fields or f.name in fields)

    def reach(self):
        seen = set()
        pending = list(self.ov['roots'])
        while pending:
            name = pending.pop()
            if name in seen:
                continue
            seen.add(name)
            if name not in self.structures:
                raise GeneratorError(f"prc.json has no structure '{name}'.")
            if name in self.ov['manual']:
                continue
            for f in self.structures[name].fields:
                if f.eligible is not None:
                    pending.extend(t for t, _ in f.eligible)
                elif f.data_type not in BUILTINS:
                    pending.append(f.data_type)
        self.reached = seen
        return sorted((self.structures[n] for n in seen if n not in self.ov['manual']), key=lambda s: s.order)

    def validate(self, generated):
        names = {}
        for n in [s.name for s in generated] + list(self.ov['manual']):
            p = pascal(n)
            if p in names:
                raise GeneratorError(f"'{n}' and '{names[p]}' get the same Rust name.")
            names[p] = n
        gen = {s.name for s in generated}
        for name, fields in self.ov['keep'].items():
            if name not in gen:
                raise GeneratorError(f'keep.{name}: not a generated structure.')
            for f in fields:
                if f != '*' and all(x.name != f for x in self.structures[name].fields):
                    raise GeneratorError(f"keep.{name}: no field '{f}'.")
        for name in self.ov['valueTypes']:
            if name not in self.ov['keep']:
                raise GeneratorError(f"valueTypes: '{name}' is not kept.")
        for s in generated:
            if s.byte_aligned:
                raise GeneratorError(f"'{s.name}' is byte aligned: it belongs to the container.")
            for f in s.fields:
                if f.name in RESERVED_LOCALS or '__' in f.name:
                    raise GeneratorError(f'{s.name}.{f.name}: the name collides with one the generated code uses.')

    def minimum_bits(self, name, underway=None):
        if name in self.ov['manual']:
            return 1
        if name in self.min_bits:
            return self.min_bits[name]
        underway = underway if underway is not None else set()
        if name in underway:
            return 0
        underway.add(name)
        bits = 0
        for f in self.structures[name].fields:
            if f.condition is not None or f.is_vector:
                continue
            if f.eligible is not None:
                each = 1
            elif f.data_type in BUILTINS:
                each = BUILTINS[f.data_type][3]
            else:
                each = self.minimum_bits(f.data_type, underway)
            bits += each * max(1, f.multiplicity)
        underway.discard(name)
        result = min(bits, 1 << 20)
        if not underway:
            self.min_bits[name] = result
        return result

    def entity_bytes(self, name):
        fields = self.ov['keep'].get(name)
        if fields is None:
            return 64
        count = len(self.structures[name].fields) if '*' in fields else len(fields)
        return (0 if name in self.ov['valueTypes'] else 32) + 8 * max(1, count)

    # ---- output

    def line(self, text=''):
        self.out.append(('    ' * self.indent + text) if text else '')

    def open(self, text):
        self.line(text + ' {')
        self.indent += 1

    def close(self, suffix=''):
        self.indent -= 1
        self.line('}' + suffix)

    def hook(self, s, key, rust):
        full = s.name + key
        work = any(not h.lstrip().startswith('debug!(') or '\n' in h for h in rust)
        if full in self.ov['hooks']:
            return self.ov['hooks'][full]
        if work and full not in self.ov['ignoredHooks']:
            raise GeneratorError(f"{full}: prc.json does something here ({' / '.join(rust)}) that prc-display.json neither translates (hooks) nor sets aside (ignoredHooks).")
        return None

    def is_used(self, s, f):
        if f.expected is not None:
            return True
        def mentions(text):
            return text is not None and f.name in IDENT.findall(text)
        index = s.fields.index(f)
        if any(mentions(x.condition) or mentions(x.size) for x in s.fields[index + 1:]):
            return True
        return any((k.startswith(s.name + '.') or k.startswith(s.name + ':')) and mentions(v) for k, v in self.ov['hooks'].items())

    def scalar_type(self, s, name, before):
        """The Rust type of a builtin scalar field read before field index `before`, else None."""
        for i, f in enumerate(s.fields):
            if f.name == name and i < before:
                if f.eligible is None and not f.is_vector and f.multiplicity == 0 and f.data_type in BUILTINS and BUILTINS[f.data_type][0]:
                    return BUILTINS[f.data_type][0]
                return None
        return None

    def translate(self, s, f, rust, as_count):
        """A condition or size of prc.json (Rust for prc-rs's structures) as Rust over the locals read
        so far: numbers as i64 (floats as f64), flags as bool. Only the forms listed are accepted: a
        guess here would be a reader that silently reads a file wrongly."""
        where = f'{s.name}.{f.name}'
        before = s.fields.index(f)
        tokens = []
        at = 0
        text = rust.rstrip()
        while at < len(text):
            m = TOKEN.match(text, at)
            if not m or m.end() == at:
                raise GeneratorError(f"{where}: cannot read '{rust}' at {at}.")
            if m.group('id'):
                tokens.append(('i', m.group('id')))
            elif m.group('num'):
                if m.group('suffix') and m.group('suffix') not in CAST_TYPES:
                    raise GeneratorError(f"{where}: unknown number suffix in '{rust}'.")
                tokens.append(('n', m.group('num')))
            else:
                tokens.append(('o', m.group('op')))
            at = m.end()
        out = []  # (kind, text, type): kind 'v' value or 'o' operator; type 'b' or 'n'
        i = 0
        def is_(j, k, t):
            return j < len(tokens) and tokens[j] == (k, t)
        while i < len(tokens):
            kind, t = tokens[i]
            if kind == 'n':
                out.append(('v', str(int(t, 0)) + 'i64', 'n'))
            elif kind == 'o':
                if t == '.':
                    raise GeneratorError(f"{where}: unexpected member access in '{rust}'.")
                if t == '!' and is_(i + 1, 'o', '!'):
                    i += 2  # "!!x" is how prc.json writes "x is true"
                    continue
                out.append(('o', t, None))
            elif t == 'as':
                if i + 1 >= len(tokens) or tokens[i + 1][0] != 'i' or tokens[i + 1][1] not in CAST_TYPES:
                    raise GeneratorError(f"{where}: unknown cast in '{rust}'.")
                i += 1
            elif t == 'self':
                if not is_(i + 1, 'o', '.'):
                    raise GeneratorError(f"{where}: 'self' alone in '{rust}'.")
                i += 1
            elif t == '_ctx':
                if not is_(i + 1, 'o', '.') or i + 2 >= len(tokens) or tokens[i + 2][0] != 'i':
                    raise GeneratorError(f"{where}: unknown use of the parsing context in '{rust}'.")
                name = tokens[i + 2][1]
                call = self.ov['contextCalls'].get(name)
                if call is None:
                    raise GeneratorError(f"{where}: unknown call on the parsing context, '{name}'.")
                typ, expr = call.split(':', 1)
                is_call = is_(i + 3, 'o', '(') and is_(i + 4, 'o', ')')
                out.append(('v', f'({expr} as i64)' if typ == 'n' else expr, typ))
                i += 4 if is_call else 2
            elif t in self.ov['constants']:
                out.append(('v', str(self.ov['constants'][t]) + 'i64', 'n'))
            elif '::' in t:
                raise GeneratorError(f"{where}: unknown constant '{t}' in '{rust}'.")
            else:
                if is_(i + 1, 'o', '.') and is_(i + 2, 'i', 'value'):
                    i += 2
                typ = self.scalar_type(s, t, before)
                if typ is None:
                    raise GeneratorError(f"{where}: '{t}' in '{rust}' is not a value read earlier in the same structure.")
                local = ident(t)
                if typ == 'bool':
                    out.append(('v', local, 'b'))
                elif typ in FLOATS:
                    out.append(('v', f'f64::from({local})', 'f'))
                else:
                    out.append(('v', f'i64::from({local})', 'n'))
            i += 1
        # Shape check, and the kinds: `!` only before a flag or a bracket.
        result = []
        depth = 0
        expect_value = True
        for k, (kind, t, typ) in enumerate(out):
            if kind == 'v':
                if not expect_value:
                    raise GeneratorError(f"{where}: two values without an operator in '{rust}'.")
                result.append(t)
                expect_value = False
            elif t == '(':
                if not expect_value:
                    raise GeneratorError(f"{where}: unexpected '(' in '{rust}'.")
                depth += 1
                result.append('(')
            elif t == ')':
                if expect_value:
                    raise GeneratorError(f"{where}: unexpected ')' in '{rust}'.")
                depth -= 1
                if depth < 0:
                    raise GeneratorError(f"{where}: unexpected ')' in '{rust}'.")
                result.append(')')
            elif t == '!':
                if not expect_value:
                    raise GeneratorError(f"{where}: unexpected '!' in '{rust}'.")
                nxt = out[k + 1] if k + 1 < len(out) else None
                if nxt is None or not (nxt[2] == 'b' or nxt[1] == '(' or nxt[1] == '!'):
                    raise GeneratorError(f"{where}: '!' before a number in '{rust}'.")
                result.append('!')
            elif t in BINARY:
                if expect_value:
                    raise GeneratorError(f"{where}: operator '{t}' without a left side in '{rust}'.")
                result.append(f' {t} ')
                expect_value = True
            else:
                raise GeneratorError(f"{where}: unexpected '{t}' in '{rust}'.")
        if expect_value or depth != 0:
            raise GeneratorError(f"{where}: the expression '{rust}' is incomplete.")
        expr = ''.join(result)
        # A lone number as a condition: true when it is not zero, as in prc-rs.
        if not as_count and len(out) == 1 and out[0][2] in ('n', 'f'):
            expr = f'{expr} != 0' if out[0][2] == 'n' else f'{expr} != 0.0'
        if as_count:
            return expr
        return expr

    def emit_reader(self, s):
        kept = s.name in self.ov['keep']
        tname = pascal(s.name)
        self.line(f'/// `{s.name}`.')
        ret = tname if kept else '()'
        self.open(f'pub fn read_{snake(s.name)}(r: &mut BitReader, ctx: &mut Context) -> Result<{ret}>')
        self.line(f'ctx.enter("{s.name}")?;')
        enter = self.hook(s, ':enter', [s.on_enter] if s.on_enter else [])
        if enter:
            self.line(enter)
        schema_after = None
        if s.name.startswith('PRC_TYPE_') and s.fields:
            has_user_data = any(f.name == 'user_data' and f.data_type == 'UserData' for f in s.fields)
            schema_after = s.fields[-2].name if len(s.fields) >= 2 and has_user_data else s.fields[-1].name
        kept_locals = []
        for f in s.fields:
            for note in f.notes:
                self.line(f'// {f.name}: {note}')
            self.emit_field(s, f, kept_locals)
            h = self.hook(s, '.' + f.name, f.on_set)
            if h:
                self.line(h)
            if f.name == schema_after:
                self.line(f'ctx.evaluate_schema(r, {s.name})?;')
                schema_after = None
        leave = self.hook(s, ':leave', [s.on_leave] if s.on_leave else [])
        if leave:
            self.line(leave)
        self.line('ctx.leave();')
        if kept:
            if kept_locals:
                self.open(f'Ok({tname}')
                for member, local in kept_locals:
                    self.line(f'{member}: {local},' if member != local else f'{member},')
                self.close(')')
            else:
                self.line(f'Ok({tname} {{}})')
        else:
            self.line('Ok(())')
        self.close()

    def emit_field(self, s, f, kept_locals):
        where = f'{s.name}.{f.name}'
        kept = self.kept_field(s, f)
        needed = kept or self.is_used(s, f)
        local = ident(f.name)
        cond = self.translate(s, f, f.condition, False) if f.condition is not None else None
        if f.variable_bits:
            raise GeneratorError(f'{where}: fields with a variable number of bits are read by hand-written code only.')
        if f.is_vector and f.size is None:
            raise GeneratorError(f'{where}: a vector without a size.')
        if f.is_vector and f.multiplicity:
            raise GeneratorError(f'{where}: both a vector and a fixed number of values.')

        def guarded(body):
            if cond is None:
                body()
            else:
                self.open(f'if {cond}')
                body()
                self.close()

        if f.eligible is not None:
            if f.data_type != 'UnsignedInteger' or f.is_vector or f.multiplicity:
                raise GeneratorError(f'{where}: a choice of entity kinds in a shape the generator does not know.')
            type_local = f'{f.name}__type'
            self.line(f'let mut {type_local} = 0u32;')
            if kept:
                self.line(f'let mut {local}: Option<Entity> = None;')
                kept_locals.append((ident(f.name), local))
                kept_locals.append((f'{f.name}_type', type_local))

            def body():
                self.line(f'{type_local} = ctx.peek(r)?;')
                self.open(f'match {type_local}')
                for t, _ in f.eligible:
                    if kept and self.kept_structure(t):
                        self.line(f'{t} => {local} = Some(Entity::{pascal(t)}(Box::new(read_{snake(t)}(r, ctx)?))),')
                    else:
                        self.line(f'{t} => {{ read_{snake(t)}(r, ctx)?; }}')
                self.line(f'other => return Err(ctx.unknown_type(r, "{where}", other)),')
                self.close()
            guarded(body)
            if not kept:
                self.line(f'let _ = {type_local};')
            return

        if f.data_type in BUILTINS:
            rtype, read, skip, min_bits, default, array = BUILTINS[f.data_type]
            if not rtype:
                if kept or f.is_vector or f.multiplicity:
                    raise GeneratorError(f'{where}: {f.data_type} can only be read past, once.')
                guarded(lambda: self.line(skip + ';'))
                return
            if f.is_vector:
                if array is None:
                    raise GeneratorError(f'{where}: no array reader for {f.data_type}.')
                count = self.translate(s, f, f.size, True)
                if needed:
                    if cond is None:
                        self.line(f'let {local}: Vec<{rtype}> = read_{array}(r, ctx, {count})?;')
                    else:
                        self.line(f'let mut {local}: Vec<{rtype}> = Vec::new();')
                        guarded(lambda: self.line(f'{local} = read_{array}(r, ctx, {count})?;'))
                else:
                    guarded(lambda: self.line(f'skip_{array}(r, ctx, {count})?;'))
            elif f.multiplicity:
                if needed:
                    self.line(f'let mut {local}: Vec<{rtype}> = Vec::with_capacity({f.multiplicity});')
                    def body():
                        self.open(f'for _ in 0..{f.multiplicity}')
                        self.line(f'{local}.push({read});')
                        self.close()
                    guarded(body)
                else:
                    def body():
                        self.open(f'for _ in 0..{f.multiplicity}')
                        self.line((skip or read) + ';')
                        self.close()
                    guarded(body)
            elif needed:
                if cond is None:
                    self.line(f'let {local}: {rtype} = {read};')
                else:
                    self.line(f'let mut {local}: {rtype} = {default};')
                    guarded(lambda: self.line(f'{local} = {read};'))
                if f.expected is not None:
                    guarded(lambda: self.line(f'ctx.expect({local}, {f.expected}, "{f.expected}")?;'))
            else:
                guarded(lambda: self.line((skip or read) + ';'))
            if kept:
                kept_locals.append((ident(f.name), local))
            return

        if f.data_type not in self.structures:
            raise GeneratorError(f"{where}: unknown type '{f.data_type}'.")
        read = f'read_{snake(f.data_type)}(r, ctx)?'
        if kept and not self.kept_structure(f.data_type):
            raise GeneratorError(f'{where} is kept, but nothing is kept of {f.data_type}.')
        tname = pascal(f.data_type)
        is_value = f.data_type in self.ov['valueTypes']
        if f.is_vector:
            count = self.translate(s, f, f.size, True)
            mb = self.minimum_bits(f.data_type)
            if mb == 0:
                self.report.append(f'{where}: an element of {f.data_type} may take no bits; the count is capped by the context.')
            if kept:
                self.line(f'let mut {local}: Vec<{tname}> = Vec::new();')
                def body():
                    self.line(f'let n = ctx.count(r, {count}, {mb})?;')
                    self.line(f'ctx.charge(n as u64 * {self.entity_bytes(f.data_type)})?;')
                    self.line(f'{local}.reserve(n.min(256));')
                    self.open('for _ in 0..n')
                    self.line(f'{local}.push({read});')
                    self.close()
                guarded(body)
            else:
                def body():
                    self.line(f'let n = ctx.count(r, {count}, {mb})?;')
                    self.open('for _ in 0..n')
                    self.line(read + ';')
                    self.close()
                guarded(body)
        elif f.multiplicity:
            if kept:
                self.line(f'let mut {local}: Vec<{tname}> = Vec::with_capacity({f.multiplicity});')
            def body():
                self.open(f'for _ in 0..{f.multiplicity}')
                self.line(f'{local}.push({read});' if kept else read + ';')
                self.close()
            guarded(body)
        elif kept:
            if cond is None:
                self.line(f'let {local}: {tname} = {read};')
            elif is_value:
                self.line(f'let mut {local}: {tname} = {tname}::default();')
                guarded(lambda: self.line(f'{local} = {read};'))
            else:
                self.line(f'let mut {local}: Option<Box<{tname}>> = None;')
                guarded(lambda: self.line(f'{local} = Some(Box::new({read}));'))
        else:
            guarded(lambda: self.line(read + ';'))
        if kept:
            kept_locals.append((ident(f.name), local))

    def emit_entity(self, s, lines):
        derive = '#[derive(Clone, Debug, Default, PartialEq)]'
        lines.append(f'/// What is kept of `{s.name}`.')
        lines.append(derive)
        lines.append(f'pub struct {pascal(s.name)} {{')
        for f in s.fields:
            if not self.kept_field(s, f):
                continue
            name = ident(f.name)
            optional = ' Default when the file does not have it.' if f.condition is not None else ''
            if f.eligible is not None:
                kinds = ', '.join(f'`{pascal(t)}`' for t, _ in f.eligible if self.kept_structure(t))
                lines.append(f'    /// `{f.name}`: one of {kinds or "nothing that is kept"}, by `{f.name}_type`; `None` for a kind nothing is kept of.{optional}')
                lines.append(f'    pub {name}: Option<Entity>,')
                lines.append(f'    /// The entity type of `{f.name}`.')
                lines.append(f'    pub {f.name}_type: u32,')
                continue
            if f.data_type in BUILTINS:
                t = BUILTINS[f.data_type][0]
                if f.is_vector or f.multiplicity:
                    t = f'Vec<{t}>'
            else:
                t = pascal(f.data_type)
                if f.is_vector or f.multiplicity:
                    t = f'Vec<{t}>'
                elif f.condition is not None and f.data_type not in self.ov['valueTypes']:
                    t = f'Option<Box<{t}>>'
            lines.append(f'    /// `{f.name}`.{optional}')
            lines.append(f'    pub {name}: {t},')
        lines.append('}')

    def run(self):
        generated = self.reach()
        self.validate(generated)
        unused = [n for n in self.ov['manual'] if n not in self.reached]
        header = [
            '// Generated by tools/prc_generate.py from src/prc/schema/prc.json (the description of the PRC format',
            '// by prc-rs, MIT, Copyright Kristof Ralovich 2025-2026) and src/prc/schema/prc-display.json, after',
            '// Caly.Rendering.Scene3D\'s generator (MIT); see THIRD_PARTY_LICENSES.md. Do not edit: change the',
            '// inputs and run the generator.',
            '',
            '#![allow(clippy::all, clippy::pedantic, unused_mut, unused_variables, non_snake_case, non_upper_case_globals, dead_code, unused_parens, unused_assignments)]',
            '',
            'use super::bits::BitReader;',
            'use super::context::*;',
            'use super::manual::*;',
            'use super::types::*;',
            'use super::Result;',
            '',
            '/// The version of the format prc.json describes.',
            f'pub const DESCRIBED_VERSION: u32 = {self.version};',
            '',
        ]
        kept_all = [s for s in generated if s.name in self.ov['keep']]
        kept_manual = [n for n, v in self.ov['manual'].items() if v == 'kept' and n in self.reached]
        # The kinds an entity field may hold.
        variants = sorted({pascal(t) for s in generated for f in s.fields if f.eligible for t, _ in f.eligible if self.kept_structure(t) and self.kept_field(s, f)})
        entities = ['/// An entity of one of several kinds, as a field allows.', '#[derive(Clone, Debug, PartialEq)]', 'pub enum Entity {']
        entities += [f'    {v}(Box<{v}>),' for v in variants]
        entities.append('}')
        entities.append('')
        for s in kept_all:
            self.emit_entity(s, entities)
            entities.append('')
        for s in generated:
            self.emit_reader(s)
            self.line()
        text = '\n'.join(header + entities + self.out).rstrip() + '\n'
        kept = len(kept_all)
        summary = (f'prc.json version {self.version}: {len(self.structures)} structures; {len(generated)} generated '
                   f'({kept} kept, {len(generated) - kept} walked), {len(self.ov["manual"])} hand-written'
                   f'{" (" + ", ".join(unused) + " not reached)" if unused else ""}, '
                   f'{sum(len(s.fields) for s in generated)} fields.')
        return text, '\n'.join([summary] + self.report)


def main():
    check = '--check' in sys.argv
    structures, version = parse_structures((SCHEMA / 'prc.json').read_text(encoding='utf-8'))
    overlay = json.loads(strip_jsonc((SCHEMA / 'prc-display.json').read_text(encoding='utf-8')))
    for src, dst in overlay.get('rewrites', {}).items():
        used = 0
        for s in structures.values():
            for f in s.fields:
                if f.condition and src in f.condition:
                    f.condition = f.condition.replace(src, dst)
                    used += 1
                if f.size and src in f.size:
                    f.size = f.size.replace(src, dst)
                    used += 1
        if not used:
            raise GeneratorError(f"rewrites: '{src}' occurs in no condition or size of prc.json.")
    text, report = Generator(structures, overlay, version).run()
    print(report)
    existing = OUTPUT.read_text(encoding='utf-8').replace('\r\n', '\n') if OUTPUT.exists() else ''
    if existing == text:
        print(f'{OUTPUT.name}: up to date.')
        return 0
    if check:
        print(f'{OUTPUT.name}: not what prc.json and prc-display.json give. Run the generator.', file=sys.stderr)
        return 1
    OUTPUT.write_text(text, encoding='utf-8', newline='\n')
    print(f'{OUTPUT.name}: written, {len(text)} characters.')
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except GeneratorError as e:
        print('Not generated: ' + str(e), file=sys.stderr)
        sys.exit(1)
