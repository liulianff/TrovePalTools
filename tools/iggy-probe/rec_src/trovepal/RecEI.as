package trovepal
{
   import flash.events.TimerEvent;
   import flash.external.ExternalInterface;
   import flash.utils.Timer;

   /**
    * Lightweight drop-in proxy for flash.external.ExternalInterface.
    *
    * Original SWF DoABC references to flash.external::ExternalInterface are
    * redirected to trovepal::RecEI. All calls and callbacks are forwarded to
    * the real ExternalInterface while buffered, single-line INI-safe JSON
    * snapshots are flushed through UIComponent.OnSaveConfig.
    */
   public class RecEI
   {
      private static const SWF_NAME:String = "__TROVEPAL_REC_SWF__";
      private static const SAVE_CFG:String = "UIComponent.OnSaveConfig";

      private static const MAX_TOTAL_EVENTS:int = 250;
      private static const MAX_PER_FN:int = 30;
      private static const MAX_HOST_EVENTS:int = 40;
      private static const MAX_STR_LEN:int = 1024;
      private static const MAX_ARR_ITEMS:int = 32;
      private static const MAX_DEPTH:int = 4;
      private static const MAX_CHUNK_BYTES:int = 14000;
      private static const FLUSH_THRESHOLD:int = 20;
      private static const FLUSH_DELAY_MS:int = 1200;

      private static var _metaSent:Boolean = false;
      private static var _totalEvents:int = 0;
      private static var _hostEvents:int = 0;
      private static var _fnCounts:Object = {};
      private static var _hostSeen:Object = {};
      private static var _lastSig:String = "";
      private static var _buffer:Array = [];
      private static var _chunkIdx:int = 0;
      private static var _timer:Timer = null;

      public static function get available():Boolean
      {
         return ExternalInterface.available;
      }

      public static function get objectID():String
      {
         return ExternalInterface.objectID;
      }

      public static function get marshallExceptions():Boolean
      {
         return ExternalInterface.marshallExceptions;
      }

      public static function set marshallExceptions(value:Boolean):void
      {
         ExternalInterface.marshallExceptions = value;
      }

      public static function call(functionName:String, ...args):*
      {
         var full:Array = [functionName];
         var i:int = 0;
         while(i < args.length)
         {
            full.push(args[i]);
            i++;
         }
         var ret:* = ExternalInterface.call.apply(null, full);
         if(functionName != null && functionName != SAVE_CFG && ret !== undefined && ret !== null)
         {
            recordHostReturn(functionName, args, ret);
         }
         return ret;
      }

      public static function addCallback(functionName:String, closure:Function):void
      {
         if(closure == null)
         {
            ExternalInterface.addCallback(functionName, null);
            return;
         }
         var wrapped:Function = function(...args):*
         {
            recordCallback(functionName, args);
            return closure.apply(null, args);
         };
         ExternalInterface.addCallback(functionName, wrapped);
      }

      private static function recordCallback(functionName:String, args:Array):void
      {
         if(functionName == null || _totalEvents >= MAX_TOTAL_EVENTS)
         {
            return;
         }
         var count:int = _fnCounts.hasOwnProperty(functionName) ? int(_fnCounts[functionName]) : 0;
         if(count >= MAX_PER_FN)
         {
            return;
         }
         try
         {
            var argsJson:String = encodeValue(args, 0);
            var sig:String = functionName + "|" + argsJson;
            if(sig == _lastSig)
            {
               return;
            }
            _lastSig = sig;
            _fnCounts[functionName] = count + 1;
            _totalEvents++;
            var entry:String = "{\"t\":\"cb\",\"fn\":" + encodeString(functionName) + ",\"a\":" + argsJson + "}";
            enqueue(entry);
         }
         catch(e:Error)
         {
         }
      }

      private static function recordHostReturn(functionName:String, args:Array, ret:*):void
      {
         if(_hostEvents >= MAX_HOST_EVENTS || _totalEvents >= MAX_TOTAL_EVENTS)
         {
            return;
         }
         try
         {
            var first:String = args.length > 0 ? encodeValue(args[0], 0) : "";
            var key:String = functionName + "|" + first;
            if(_hostSeen.hasOwnProperty(key))
            {
               return;
            }
            _hostSeen[key] = true;
            _hostEvents++;
            _totalEvents++;
            var entry:String = "{\"t\":\"h\",\"fn\":" + encodeString(functionName) + ",\"a\":" + encodeValue(args, 0) + ",\"r\":" + encodeValue(ret, 0) + "}";
            enqueue(entry);
         }
         catch(e:Error)
         {
         }
      }

      private static function enqueue(entry:String):void
      {
         if(!_metaSent)
         {
            _metaSent = true;
            try
            {
               ExternalInterface.call(SAVE_CFG, SWF_NAME, "_meta", "{\"v\":1,\"swf\":" + encodeString(SWF_NAME) + "}");
            }
            catch(e:Error)
            {
            }
         }
         _buffer.push(entry);
         if(_buffer.length >= FLUSH_THRESHOLD)
         {
            flushNow();
         }
         else
         {
            scheduleFlush();
         }
      }

      private static function scheduleFlush():void
      {
         if(_timer == null)
         {
            _timer = new Timer(FLUSH_DELAY_MS, 1);
            _timer.addEventListener(TimerEvent.TIMER_COMPLETE, onFlushTimer);
         }
         if(!_timer.running)
         {
            _timer.reset();
            _timer.start();
         }
      }

      private static function onFlushTimer(event:TimerEvent):void
      {
         flushNow();
      }

      private static function flushNow():void
      {
         if(_timer != null && _timer.running)
         {
            _timer.stop();
         }
         if(_buffer.length == 0)
         {
            return;
         }
         var chunk:Array = [];
         var size:int = 2; // []
         while(_buffer.length > 0)
         {
            var item:String = String(_buffer[0]);
            var add:int = item.length + (chunk.length > 0 ? 1 : 0);
            if(chunk.length > 0 && size + add > MAX_CHUNK_BYTES)
            {
               emitChunk(chunk);
               chunk = [];
               size = 2;
            }
            _buffer.shift();
            chunk.push(item);
            size += item.length + (chunk.length > 1 ? 1 : 0);
         }
         if(chunk.length > 0)
         {
            emitChunk(chunk);
         }
      }

      private static function emitChunk(chunk:Array):void
      {
         var payload:String = "[" + chunk.join(",") + "]";
         var key:String = "c_" + String(_chunkIdx);
         _chunkIdx++;
         try
         {
            ExternalInterface.call(SAVE_CFG, SWF_NAME, key, payload);
         }
         catch(e:Error)
         {
         }
      }

      private static function encodeValue(v:*, depth:int):String
      {
         if(v === undefined)
         {
            return "{\"$iggy\":\"undefined\"}";
         }
         if(v === null)
         {
            return "null";
         }
         if(v is Boolean)
         {
            return v ? "true" : "false";
         }
         if(v is Number)
         {
            var n:Number = Number(v);
            if(isNaN(n) || !isFinite(n))
            {
               return "null";
            }
            return String(n);
         }
         if(v is String)
         {
            return encodeString(String(v));
         }
         if(depth >= MAX_DEPTH)
         {
            return "\"[depth]\"";
         }
         if(v is Array)
         {
            var arr:Array = v as Array;
            var parts:Array = [];
            var lim:int = arr.length < MAX_ARR_ITEMS ? arr.length : MAX_ARR_ITEMS;
            var i:int = 0;
            while(i < lim)
            {
               parts.push(encodeValue(arr[i], depth + 1));
               i++;
            }
            return "[" + parts.join(",") + "]";
         }
         var out:Array = [];
         var count:int = 0;
         for(var k:String in v)
         {
            if(count >= MAX_ARR_ITEMS)
            {
               break;
            }
            out.push(encodeString(k) + ":" + encodeValue(v[k], depth + 1));
            count++;
         }
         return "{" + out.join(",") + "}";
      }

      private static function encodeString(s:String):String
      {
         if(s.length > MAX_STR_LEN)
         {
            s = s.substring(0, MAX_STR_LEN);
         }
         var out:String = "\"";
         var len:int = s.length;
         var i:int = 0;
         while(i < len)
         {
            var ch:String = s.charAt(i);
            var code:int = s.charCodeAt(i);
            if(code == 34)
            {
               out += "\\\"";
            }
            else if(code == 92)
            {
               out += "\\\\";
            }
            else if(code == 10)
            {
               out += "\\n";
            }
            else if(code == 13)
            {
               out += "\\r";
            }
            else if(code == 9)
            {
               out += "\\t";
            }
            else if(code < 32)
            {
               var hex:String = code.toString(16);
               while(hex.length < 4)
               {
                  hex = "0" + hex;
               }
               out += "\\u" + hex;
            }
            else
            {
               out += ch;
            }
            i++;
         }
         return out + "\"";
      }
   }
}
