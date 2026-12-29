package {
    import flash.desktop.NativeApplication;
    import flash.display.*;
    import flash.events.*;
    import flash.filesystem.*;
    import flash.net.URLRequest;
    import flash.text.TextField;
    import flash.utils.setTimeout;

    public class Runner extends Sprite {
        private var movie:Loader = new Loader();
        public function Runner() {
            addChild(movie);
            movie.contentLoaderInfo.addEventListener(Event.COMPLETE, loaded);
            setTimeout(function():void { NativeApplication.nativeApplication.exit(2); }, 5000);
            movie.load(new URLRequest("movie.swf"));
        }
        private function loaded(event:Event):void {
            var display:DisplayObjectContainer = DisplayObjectContainer(movie.content);
            var item:Object = display;
            var values:Array = [display.alpha, display.numChildren,
                display is MovieClip ? MovieClip(display).totalFrames : 0];
            if ("butPlus5" in item) {
                item.setScore(3);
                var click:MouseEvent = new MouseEvent(MouseEvent.CLICK);
                if (item.butPlus5.hasEventListener(MouseEvent.CLICK)) {
                    item.butPlus5.dispatchEvent(click);
                } else {
                    item.onPlus5(click);
                }
                values.push(item.getScore());
                item.onMultiply2(click);
                values.push(item.getScore());
                item.onReset(click);
                values.push(item.getScore());
            } else if (display.numChildren && display.getChildAt(0) is TextField) {
                values.push(TextField(display.getChildAt(0)).text);
            }
            var out:FileStream = new FileStream();
            var dir:File = new File(File.applicationDirectory.nativePath);
            out.open(dir.resolvePath("result.txt"), FileMode.WRITE);
            out.writeUTFBytes(values.join("|"));
            out.close();
            NativeApplication.nativeApplication.exit(0);
        }
    }
}
