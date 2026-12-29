package {
    import flash.display.*;
    import flash.desktop.NativeApplication;
    import flash.filesystem.*;
    import flash.events.*;
    import flash.net.URLRequest;
    import flash.system.*;
    import flash.utils.*;
    import probe.external.ExternalInterface;
    import probe.external.hostStage;

    public class Host extends Sprite {
        private static var bindings:Object;
        private static var current:ApplicationDomain;
        private static var supplied:Array = [];

        public static function bind(target:Object, owner:String):void {
            var fields:Object = bindings[owner];
            if (!fields) return;
            for (var name:String in fields) {
                if (!(name in target) || target[name] != null) continue;
                var type:Class = current.getDefinition(fields[name]) as Class;
                target[name] = new type();
                supplied.push(owner + "." + name);
            }
        }
        private var loader:Loader = new Loader();
        private var domain:ApplicationDomain = new ApplicationDomain(ApplicationDomain.currentDomain);
        private var dir:File = new File(File.applicationDirectory.nativePath);
        private var errors:Array = [];
        public function Host() {
            hostStage = stage;
            current = domain;
            var config:FileStream = new FileStream();
            config.open(dir.resolvePath("bindings.json"),FileMode.READ);
            bindings = JSON.parse(config.readUTFBytes(config.bytesAvailable));
            config.close();
            loader.uncaughtErrorEvents.addEventListener(UncaughtErrorEvent.UNCAUGHT_ERROR, function(e:UncaughtErrorEvent):void {
                errors.push(e.error is Error ? ((e.error as Error).getStackTrace() || String(e.error)) : String(e.error));
                e.preventDefault();
            });
            if (bindings.feedEntries) {
                loader.contentLoaderInfo.addEventListener(Event.INIT, function(e:Event):void {
                    var board:Object = loader.content;
                    for (var i:int=0; i<5; i++) {
                        board.AddEntry("test"+i,"Sample "+i,false,false,"",1,2,3,"","","","",false);
                    }
                    board.SetLeaderboardData("Board","Test",false,"1 day",false,false,false,"Cost");
                    addChild(loader);
                });
            } else {
                addChild(loader);
            }
            loader.contentLoaderInfo.addEventListener(Event.COMPLETE, loaded);
            setTimeout(function():void { finish({timeout:true}); }, 3000);
            loader.load(new URLRequest("movie.swf"), new LoaderContext(false,domain));
        }
        private function loaded(e:Event):void {
            setTimeout(check, 100);
        }
        private function check():void {
            try {
                var stream:FileStream = new FileStream();
                stream.open(dir.resolvePath("class.txt"),FileMode.READ);
                var key:String = stream.readUTFBytes(stream.bytesAvailable);
                stream.close();
                var rootMovie:DisplayObjectContainer = DisplayObjectContainer(loader.content);
                var type:Class = domain.getDefinition(key) as Class;
                var clip:MovieClip = new type();
                var count:int = 0;
                clip.addEventListener(Event.ADDED, function(e:Event):void { if (e.target === clip) count++; });
                addChild(clip);
                clip.stop();
                var registered:Array = [];
                for (var name:String in ExternalInterface.callbacks) registered.push(name);
                finish({rootType:getQualifiedClassName(rootMovie), children:rootMovie.numChildren,
                    rootAlpha:rootMovie.alpha, rootFrames:rootMovie is MovieClip ? MovieClip(rootMovie).totalFrames : 0,
                    clipType:getQualifiedClassName(clip), alpha:clip.alpha, frame:clip.currentFrame,
                    frames:clip.totalFrames, nested:clip.numChildren, added:count,
                    callbacks:registered.sort(), calls:ExternalInterface.calls});
            } catch (err:Error) { finish({failure:String(err)}); }
        }
        private function finish(result:Object):void {
            result.errors = errors;
            result.supplied = supplied.sort();
            var out:FileStream = new FileStream();
            out.open(dir.resolvePath("result.txt"),FileMode.WRITE);
            out.writeUTFBytes(JSON.stringify(result));
            out.close();
            NativeApplication.nativeApplication.exit(0);
        }
    }
}
