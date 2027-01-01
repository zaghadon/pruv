<?php

namespace App\Models;

use App\Enums\PaperSize;
use App\Enums\PrintStage;
use Illuminate\Database\Eloquent\Model;

class CopyJob extends Model
{
    protected $guarded = [];

    protected $casts = [
        'paper' => PaperSize::class,
        'status' => PrintStage::class,
    ];
}
