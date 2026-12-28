import com.jpexs.decompiler.flash.SWF;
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

    public static void main(String[] args) throws Exception {
        var sites = new HashMap<String, String>();
        for (String line : Files.readAllLines(Path.of(args[2]))) {
            var parts = line.split(" ", 2);
            if (sites.put(parts[0], parts[1]) != null) throw new IllegalStateException(line);
        }
        if (args.length == 4) {
            System.out.println("Checking original AVM2");
            visit(read(Path.of(args[3])), sites, false);
        }
        var movie = read(Path.of(args[0]));
        visit(movie, sites, true);
        var output = Path.of(args[1]);
        try (var stream = Files.newOutputStream(output)) {
            movie.saveTo(stream);
        }
        visit(read(output), sites, false);
    }
}
