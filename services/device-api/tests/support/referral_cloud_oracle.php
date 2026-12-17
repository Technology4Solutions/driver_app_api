<?php
// Isolated parity harness: runs the ORIGINAL Cloud controller with its original
// validation and SQL. Only framework transport/logging/table access are adapted.
// Never serve this outside a disposable Docker network.
namespace Cake\Log {
    class Log { public static function __callStatic($name, $args) {} }
}
namespace Cake\ORM {
    class TableRegistry {
        public static function get($name) { return new class {
            public function getConnection() { return $GLOBALS['parityConnection']; }
        }; }
    }
}
namespace App\Controller {
    class APIService {
        public function getDefaultReaxiumMessage() {return ['ReaxiumResponse'=>['code'=>0,'message'=>'','object'=>[]]];}
        public function basicOrBearerWebServiceBuilder($required,$namespace,$method) {
            $body=$GLOBALS['parityBody'];
            if (!isset($body['ReaxiumParameters'][$namespace]) || !is_array($body['ReaxiumParameters'][$namespace])) {
                return ['ReaxiumResponse'=>['code'=>4,'message'=>'Invalid Json Header','object'=>[]]];
            }
            $p=$body['ReaxiumParameters'][$namespace];
            $result=\App\Util\ReaxiumUtil::validateParameters($required,$p);
            return ['ReaxiumResponse'=>['code'=>$result['code'],'message'=>$result['message'],'object'=>$p]];
        }
        public function isASuccessfulResult($result) {return $result['code']==0;}
        public function setSuccessfulResponseWithObject($response,$object) {return ['ReaxiumResponse'=>['code'=>0,'message'=>'SUCCESSFUL REQUEST','object'=>$object]];}
        public function setExceptionMessage($response,$error) {return ['ReaxiumResponse'=>['code'=>3,'message'=>$error->getMessage(),'object'=>[]]];}
        public function returnAJson($response) {$GLOBALS['parityResponse']=$response;}
    }
}
namespace {
    final class ParityStatement {
        private $stmt;
        public function __construct($stmt) {$this->stmt=$stmt;}
        public function fetch($mode) {return $this->stmt->fetch(\PDO::FETCH_ASSOC);}
        public function fetchAll($mode) {return $this->stmt->fetchAll(\PDO::FETCH_ASSOC);}
    }
    final class ParityConnection {
        public $pdo;
        public function __construct($pdo) {$this->pdo=$pdo;}
        public function execute($sql,$params=[]) {$stmt=$this->pdo->prepare($sql);$stmt->execute($params);return new ParityStatement($stmt);}
        public function begin() {$this->pdo->beginTransaction();}
        public function commit() {$this->pdo->commit();}
        public function rollback() {$this->pdo->rollBack();}
        public function getDriver() {return $this;}
        public function lastInsertId(...$ignored) {return $this->pdo->lastInsertId();}
    }
    header('Content-Type: application/json');
    date_default_timezone_set('UTC');
    $pdo=new \PDO(getenv('REFERRAL_ORACLE_DSN'),'root','referral-test-password',[
        \PDO::ATTR_ERRMODE=>\PDO::ERRMODE_EXCEPTION,\PDO::ATTR_EMULATE_PREPARES=>true,\PDO::ATTR_STRINGIFY_FETCHES=>false,
    ]);
    if ($pdo->query('SELECT DATABASE()')->fetchColumn() !== 'referral_services_cloud_test') {throw new \RuntimeException('Disposable oracle schema required');}
    $path=parse_url($_SERVER['REQUEST_URI'],PHP_URL_PATH);
    if ($path==='/reset') {
        $pdo->exec(file_get_contents('/app/services/device-api/tests/fixtures/referral_services.sql'));
        echo '{}';return;
    }
    if ($path==='/sql') {
        $pdo->exec(file_get_contents('php://input'));echo '{}';return;
    }
    define('WEB_SERVICE_RESPONSE_SIGNATURE','ReaxiumResponse');
    define('ASSETS_SERVER_FOLDER','https://assets.test/');
    $GLOBALS['parityConnection']=new ParityConnection($pdo);
    $GLOBALS['parityBody']=json_decode(file_get_contents('php://input'),true);
    require '/cloud/src/Exception/SQLInjectionException.php';
    require '/cloud/src/Util/ReaxiumUtil.php';
    require '/cloud/src/Controller/ReferralController.php';
    $method=basename($path);
    if (!in_array($method,['save','edit','listForDriver','detail','listBehaviorItems'],true)) {http_response_code(404);echo '{}';return;}
    $controller=new \App\Controller\ReferralController();
    $controller->$method();
    echo json_encode($GLOBALS['parityResponse'],JSON_THROW_ON_ERROR);
}
