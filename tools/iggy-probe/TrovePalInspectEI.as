package {
    import flash.external.ExternalInterface;

    // Preview only. Send keys, never substitute a serialized value for the
    // actual AS3 parameters or result. The native bridge reads those itself.
    public final class TrovePalInspectEI {
        public static function get available():Boolean { return ExternalInterface.available; }
        public static function get objectID():String { return ExternalInterface.objectID; }
        public static function get marshallExceptions():Boolean { return ExternalInterface.marshallExceptions; }
        public static function set marshallExceptions(v:Boolean):void { ExternalInterface.marshallExceptions = v; }

        public static function addCallback(name:String, fn:Function):void {
            if (fn == null) {
                ExternalInterface.addCallback(name, null);
                ExternalInterface.call("__TrovePal_Fields_v1","unbind",name,false);
                return;
            }
            ExternalInterface.addCallback(name, function(...args):* {
                var v:* = fn.apply(null, args);
                if (v is Array || typeof v == "object" && v !== null)
                    describe("return", name, v);
                return v;
            });
            ExternalInterface.call("__TrovePal_Fields_v1","bind",name,true);
        }
        public static function call(name:String, ...args):* {
            for each (var v:* in args) {
                if (v is Array || typeof v == "object" && v !== null) {
                    describe("args", name, args);
                    break;
                }
            }
            return ExternalInterface.call.apply(null, [name].concat(args));
        }
        private static function describe(direction:String, name:String, v:*):void {
            var hint:*;
            try {
                hint = shape(v, [], {left:256, chars:8192});
            } catch (e:*) {
                hint = ["!"];
            }
            ExternalInterface.call("__TrovePal_Fields_v1", direction, name, hint);
        }
        private static function shape(v:*, ancestors:Array, budget:Object):* {
            if (--budget.left < 0 || ancestors.length > 8) throw new Error();
            if (v === null || typeof v != "object") return 0;
            if (ancestors.indexOf(v) >= 0) throw new Error();
            ancestors.push(v);
            var result:Array;
            if (v is Array) {
                result = ["a"];
                if (v.length > budget.left) throw new Error();
                for (var i:int=0; i<v.length; i++)
                    result.push(shape(v[i],ancestors,budget));
            } else {
                result = ["o"];
                for (var k:String in v) {
                    budget.chars -= k.length;
                    if (budget.chars < 0) throw new Error();
                    result.push(k, shape(v[k],ancestors,budget));
                }
            }
            ancestors.pop();
            return result;
        }
    }
}
