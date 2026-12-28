import com.jpexs.decompiler.flash.SWF;
import com.jpexs.decompiler.flash.abc.ABC;
import com.jpexs.decompiler.flash.abc.avm2.AVM2Code;
import com.jpexs.decompiler.flash.abc.avm2.parser.pcode.ASM3Parser;
import com.jpexs.decompiler.flash.abc.avm2.parser.pcode.MissingSymbolHandler;
import com.jpexs.decompiler.flash.abc.types.Float4;
import com.jpexs.decompiler.flash.abc.types.MethodBody;
import macromedia.asc.util.Decimal128;
import com.jpexs.decompiler.flash.abc.types.MethodInfo;
import com.jpexs.decompiler.flash.configuration.Configuration;
import com.jpexs.decompiler.flash.exporters.modes.ScriptExportMode;
import com.jpexs.decompiler.flash.helpers.HighlightedTextWriter;
import com.jpexs.decompiler.flash.abc.avm2.instructions.AVM2Instruction;
import com.jpexs.decompiler.flash.abc.types.traits.TraitMethodGetterSetter;
import com.jpexs.decompiler.flash.tags.Tag;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Set;
import java.util.Map;
import java.util.HashMap;
import java.util.HashSet;

// Link explicit constructsuper, coerce and void-return sites, using FFDec
// to adjust branch offsets and exception ranges and then re-read the result.
class LinkAvm2 {
    private static SWF read(Path file) throws Exception {
        try (var in = Files.newInputStream(file)) {
            return new SWF(in, false);
        }
    }

    private static void visit(SWF movie, Map<String, String> expected, boolean linking) {
        var matched = new HashSet<String>();
        var found = new HashSet<String>();
        for (var tag : movie.getAbcList()) {
            var abc = tag.getABC();
            var pool = abc.constants;
            for (var owner : abc.instance_info) {
                var cls = pool.getMultiname(owner.name_index);
                var pkg = pool.getNamespace(cls.namespace_index);
                String prefix = (pkg.name_index == 0 ? "" : pool.getString(pkg.name_index))
                        + ":" + pool.getString(cls.name_index) + ".";
                for (var trait : owner.instance_traits.traits) {
                    if (!(trait instanceof TraitMethodGetterSetter method)) continue;
                    String site = prefix + pool.getString(pool.getMultiname(trait.name_index).name_index);
                    if (!expected.containsKey(site)) continue;
                    if (!matched.add(site)) throw new IllegalStateException("Ambiguous method " + site);
                    var body = abc.bodies.get(abc.findBodyIndex(method.method_info));
                    var ops = body.getCode().code;
                    String kind = expected.get(site);
                    if (kind.equals("void")) {
                        var info = abc.method_info.get(method.method_info);
                        int type = pool.getQnameId("void", 0x16, "", linking);
                        if (type <= 0 || info.ret_type != (linking ? 0 : type)
                                || ops.stream().noneMatch(op -> op.definition.instructionCode == 0x48)
                                || !found.add(site)) throw new IllegalStateException(site);
                        if (linking) {
                            info.ret_type = type;
                            ((Tag) tag).setModified(true);
                        } else System.out.println("Verified void / returnvalue in " + site);
                        continue;
                    }
                    if (!kind.equals("super")) {
                        int split = kind.lastIndexOf('.');
                        int type = pool.getQnameId(kind.substring(split + 1), 0x16, kind.substring(0, split), linking);
                        if (type <= 0) throw new IllegalStateException(kind);
                        int receiver = -1;
                        for (int i = 0; i < ops.size(); ++i) {
                            var op = ops.get(i);
                            int opcode = op.definition.instructionCode;
                            if (!linking) {
                                if (opcode == 0x80 && op.operands[0] == type) {
                                    if (!found.add(site)) throw new IllegalStateException(site);
                                    System.out.println("Verified coerce " + kind + " in " + site);
                                }
                                continue;
                            }
                            if (opcode != 0x5d && opcode != 0x46) continue;
                            var mn = pool.getMultiname(op.operands[0]);
                            if (mn.name_index <= 0 || !"__avm2_coerce".equals(pool.getString(mn.name_index))) continue;
                            if (opcode == 0x5d) {
                                if (receiver >= 0) throw new IllegalStateException(site);
                                receiver = i;
                            } else {
                                if (receiver < 0 || op.operands[1] != 1 || !found.add(site))
                                    throw new IllegalStateException(site);
                                body.replaceInstruction(i, new AVM2Instruction(op.getAddress(), 0x80, new int[]{type}));
                                body.replaceInstruction(receiver, new AVM2Instruction(
                                        ops.get(receiver).getAddress(), 0x02, null));
                                body.setModified();
                                ((Tag) tag).setModified(true);
                                receiver = -1;
                            }
                        }
                        continue;
                    }
                    for (int i = 1; i < ops.size(); ++i) {
                        var op = ops.get(i);
                        if (linking) {
                            int opcode = op.definition.instructionCode;
                            if ((opcode != 0x4f && opcode != 0x46) || op.operands[1] != 0) continue;
                            var mn = pool.getMultiname(op.operands[0]);
                            if (mn.name_index <= 0 || !"__avm2_constructsuper0".equals(pool.getString(mn.name_index))) continue;
                        } else if (op.definition.instructionCode != 0x49 || op.operands[0] != 0) {
                            continue;
                        }
                        int start = i;
                        // Strict ASC lowers (this as Object) on a sealed class to
                        // getlocal0, findpropstrict Object, getproperty Object, astypelate.
                        if (linking && i >= 4 && ops.get(i - 1).definition.instructionCode == 0x87) {
                            int object = pool.getQnameId("Object", 0x16, "", false);
                            var find = ops.get(i - 3);
                            var get = ops.get(i - 2);
                            if (object <= 0 || find.definition.instructionCode != 0x5d
                                    || get.definition.instructionCode != 0x66
                                    || find.operands[0] != object || get.operands[0] != object)
                                throw new IllegalStateException("Unexpected cast: " + site);
                            start = i - 3;
                        }
                        if (ops.get(start - 1).definition.instructionCode != 0xd0 || !found.add(site)) {
                            throw new IllegalStateException("Ambiguous receiver or site: " + site);
                        }
                        if (linking) {
                            // ASC emits either callpropvoid or callproperty/pop.
                            if (op.definition.instructionCode == 0x46) {
                                var pop = ops.get(i + 1);
                                if (pop.definition.instructionCode != 0x29) throw new IllegalStateException(site);
                                body.replaceInstruction(i + 1, new AVM2Instruction(pop.getAddress(), 0x02, null));
                            }
                            for (int j = i; j > start; --j)
                                body.replaceInstruction(j, new AVM2Instruction(ops.get(j).getAddress(), 0x02, null));
                            body.replaceInstruction(start, new AVM2Instruction(ops.get(start).getAddress(), 0x49, new int[]{0}));
                            body.setModified();
                            ((Tag) tag).setModified(true);
                        } else {
                            System.out.println("Verified getlocal0 / constructsuper 0 in " + site);
                        }
                    }
                }
            }
        }
        if (!expected.keySet().equals(found)) throw new IllegalStateException("Expected " + expected + ", got " + found);
    }

    // Cross-ABC transfer via symbolic p-code, never raw constant-pool indices.
    // Restrict the initial format to public, parameterless void instance methods.
    // The target pool may lack literals (including debugfile strings) that
    // occur only in the original body. Let FFDec intern them by value.
    private static final MissingSymbolHandler INTERN = new MissingSymbolHandler() {
        public boolean missingString(String value) { return true; }
        public boolean missingInt(long value) { return true; }
        public boolean missingUInt(long value) { return true; }
        public boolean missingDouble(double value) { return true; }
        public boolean missingFloat(float value) { return true; }
        public boolean missingFloat4(Float4 value) { return true; }
        public boolean missingDecimal(Decimal128 value) { return true; }
    };

    private record Target(ABC abc, Tag tag, MethodInfo info, MethodBody body) {
        String assembly() throws Exception {
            var writer = new HighlightedTextWriter(Configuration.getCodeFormatting(), false);
            body.getCode().toASMSource(abc, abc.constants, info, body, ScriptExportMode.PCODE, writer);
            return writer.toString();
        }

        void assemble(String text) throws Exception {
            var code = ASM3Parser.parse(abc, new java.io.StringReader(text), null, INTERN, body, info);
            body.setCode(code);
            body.setModified();
            tag.setModified(true);
        }
    }

    // Pool renumbering changes U30 lengths. Compare branches by instruction
    // position, including label positions, without rewriting string operands.
    private static String canonical(String text) {
        var labels = new HashMap<String, String>();
        var definition = java.util.regex.Pattern.compile("(?m)^\\h*(ofs[0-9a-fA-F]+):\\h*$");
        var it = definition.matcher(text);
        while (it.find()) labels.put(it.group(1), "L" + labels.size());
        var reference = java.util.regex.Pattern.compile(
                "(?m)^(\\h*(?:(?:jump|if[a-z]+)\\h+)?)(ofs[0-9a-fA-F]+)(?=:|\\h*$)");
        return reference.matcher(text).replaceAll(m ->
                m.group(1) + labels.getOrDefault(m.group(2), m.group(2)));
    }

    private static Map<String, Target> targets(SWF movie, Set<String> requested) {
        var result = new HashMap<String, Target>();
        for (var tag : movie.getAbcList()) {
            var abc = tag.getABC();
            var pool = abc.constants;
            for (var owner : abc.instance_info) {
                var cls = pool.getMultiname(owner.name_index);
                var pkg = pool.getNamespace(cls.namespace_index);
                String prefix = (pkg.name_index == 0 ? "" : pool.getString(pkg.name_index))
                        + ":" + pool.getString(cls.name_index) + ".";
                for (var trait : owner.instance_traits.traits) {
                    if (!(trait instanceof TraitMethodGetterSetter method)) continue;
                    var name = pool.getMultiname(trait.name_index);
                    var site = prefix + pool.getString(name.name_index);
                    if (!requested.contains(site)) continue;
                    var info = abc.method_info.get(method.method_info);
                    var ns = pool.getNamespace(name.namespace_index);
                    if (method.kindType != 1 || pkg.kind != 0x16 || ns.kind != 0x16
                            || (ns.name_index != 0 && !pool.getString(ns.name_index).isEmpty())
                            || info.param_types.length != 0 || info.flagNeed_rest()
                            || info.ret_type != pool.getQnameId("void", 0x16, "", false))
                        throw new IllegalArgumentException("Unsupported signature: " + site);
                    var body = abc.bodies.get(abc.findBodyIndex(method.method_info));
                    for (var op : body.getCode().code) {
                        for (int type : op.definition.operands) {
                            if (type == AVM2Code.DAT_METHOD_INDEX || type == AVM2Code.DAT_CLASS_INDEX)
                                throw new IllegalArgumentException("ABC-local reference: " + site);
                        }
                    }
                    if (result.put(site, new Target(abc, (Tag) tag, info, body)) != null)
                        throw new IllegalArgumentException("Ambiguous method: " + site);
                }
            }
        }
        if (!result.keySet().equals(requested))
            throw new IllegalArgumentException("Requested " + requested + ", found " + result.keySet());
        return result;
    }

    public static void main(String[] args) throws Exception {
        var sites = new HashMap<String, String>();
        for (String line : Files.readAllLines(Path.of(args[2]))) {
            var parts = line.split(" ", 2);
            if (sites.put(parts[0], parts[1]) != null) throw new IllegalStateException(line);
        }
        var requested = args.length > 4 ? Set.of(java.util.Arrays.copyOfRange(args, 4, args.length)) : Set.<String>of();
        var original = new HashMap<String, String>();
        if (args.length >= 4) {
            System.out.println("Checking original AVM2");
            var reference = read(Path.of(args[3]));
            visit(reference, sites, false);
            if (!requested.isEmpty()) {
                for (var e : targets(reference, requested).entrySet())
                    original.put(e.getKey(), e.getValue().assembly());
            }
        }
        var movie = read(Path.of(args[0]));
        visit(movie, sites, true);
        if (!requested.isEmpty()) {
            for (var e : targets(movie, requested).entrySet())
                e.getValue().assemble(original.get(e.getKey()));
        }
        var output = Path.of(args[1]);
        try (var stream = Files.newOutputStream(output)) {
            movie.saveTo(stream);
        }
        var linked = read(output);
        visit(linked, sites, false);
        if (!requested.isEmpty()) {
            for (var e : targets(linked, requested).entrySet()) {
                if (!canonical(original.get(e.getKey())).equals(canonical(e.getValue().assembly())))
                    throw new IllegalStateException("P-code mismatch: " + e.getKey());
                System.out.println("Verified method fidelity: " + e.getKey());
            }
        }
    }
}
