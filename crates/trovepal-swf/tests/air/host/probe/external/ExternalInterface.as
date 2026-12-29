package probe.external {
    public class ExternalInterface {
        public static const available:Boolean = true;
        public static var marshallExceptions:Boolean;
        public static var objectID:String = "ui";
        public static var callbacks:Object = {};
        public static var calls:Array = [];
        public static function addCallback(name:String, fn:Function):void {
            if (fn == null) delete callbacks[name];
            else callbacks[name] = fn;
        }
        public static function call(name:String, ...args):* {
            calls.push(name);
            return null;
        }
    }
}
